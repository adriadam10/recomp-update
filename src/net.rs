//! What is asked of the internet: a short text, or a file checked against its SHA-256.

use crate::Result;
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use ureq::Agent;
use ureq::http::HeaderMap;
use ureq::tls::{Certificate, RootCerts, TlsConfig};

const USER_AGENT: &str = "recomp-update";
/// Tries at a file before giving up; each goes on from where the last one was cut.
const TRIES: u32 = 5;

/// Mozilla's certificates and the system's: Windows keeps only some and fetches the others when they are needed, and a player's
/// antivirus or network may add its own to the system.
fn certificates() -> RootCerts {
    let system = rustls_native_certs::load_native_certs().certs;
    let all = webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().chain(&system);
    RootCerts::Specific(Arc::new(all.map(|cert| Certificate::from_der(cert).to_owned()).collect()))
}

fn agent() -> &'static Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        // (Its successor needs more than a C compiler to build on Windows.)
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let tls = TlsConfig::builder()
            .unversioned_rustls_crypto_provider(Arc::new(provider))
            .root_certs(certificates())
            .build();
        // No limit for the whole: a slow line may need long. Only for the silences.
        let wait = Some(Duration::from_secs(30));
        let config = Agent::config_builder().tls_config(tls).http_status_as_error(false);
        Agent::new_with_config(
            config
                .timeout_connect(wait)
                .timeout_recv_response(wait)
                .timeout_per_read(wait)
                .build(),
        )
    })
}

pub struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    pub text: String,
}

/// A short text, asked for once and with little patience: nothing should wait for it. Whatever its status.
pub fn ask(url: &str, token: Option<&str>) -> Result<Answer> {
    let mut request = agent()
        .get(url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json, */*");
    if let Some(token) = token {
        request = request.header("Authorization", format!("Bearer {token}"));
    }
    let mut answer = request.config().timeout_global(Some(Duration::from_secs(10))).build().call()?;
    let text = answer.body_mut().read_to_string()?;
    Ok(Answer {
        status: answer.status().as_u16(),
        headers: answer.headers().clone(),
        text,
    })
}

/// Downloads `url` to `file`, checked against its SHA-256. What an earlier try left in `file` with `.part` is kept and gone on
/// from. `progress` is told the bytes there are so far.
pub fn download(url: &str, sha256: &str, file: &Path, progress: &dyn Fn(u64)) -> Result<()> {
    let part = file.with_added_extension("part");
    insist(url, || go_on(url, &part, progress))?;
    let found = sha256_of(&part)?;
    if !found.eq_ignore_ascii_case(sha256) {
        // Not gone on from again: what is wrong may be anywhere in it.
        std::fs::remove_file(&part)?;
        return Err(format!("{url}: what came is not the file expected (SHA-256 {found}); try again").into());
    }
    Ok(std::fs::rename(&part, file)?)
}

fn insist(url: &str, go_on: impl Fn() -> Result<()>) -> Result<()> {
    let mut tries = 1;
    while let Err(e) = go_on() {
        if tries == TRIES {
            return Err(format!("{url}: {e}").into());
        }
        std::thread::sleep(Duration::from_secs(1 << tries));
        tries += 1;
    }
    Ok(())
}

/// Downloads `length` bytes of `url` from `from` to `file`, and goes on from what an earlier try left in it. What they are is
/// for the one who asks to check.
pub fn piece(url: &str, from: u64, length: u64, file: &Path, progress: &dyn Fn(u64)) -> Result<()> {
    let whole = std::cell::Cell::new(false);
    insist(url, || {
        let have = file.metadata().map_or(0, |m| m.len());
        if have >= length {
            return if have == length {
                Ok(())
            } else {
                Err("there is too much of it".into())
            };
        }
        let range = format!("bytes={}-{}", from + have, from + length - 1);
        let request = agent().get(url).header("User-Agent", USER_AGENT).header("Range", range);
        let answer = request.call()?;
        match answer.status().as_u16() {
            206 => {}
            // It will not do it at the next try either.
            200 => {
                whole.set(true);
                return Ok(());
            }
            status => return Err(format!("the server answers {status} to a range").into()),
        }
        let out = OpenOptions::new().create(true).append(true).open(file)?;
        let all = write(answer.into_body().into_reader().take(length - have), out, have, progress)?;
        if all == length { Ok(()) } else { Err("it was cut".into()) }
    })?;
    if whole.get() {
        Err("the server gives no parts of a file".into())
    } else {
        Ok(())
    }
}

fn go_on(url: &str, part: &Path, progress: &dyn Fn(u64)) -> Result<()> {
    let mut have = part.metadata().map_or(0, |m| m.len());
    let mut request = agent().get(url).header("User-Agent", USER_AGENT);
    if have > 0 {
        request = request.header("Range", format!("bytes={have}-"));
    }
    let answer = request.call()?;
    // A server that does not go on from a point sends it all again.
    let goes_on = match answer.status().as_u16() {
        // Nothing left after what there is: whether it is right, its SHA-256 says.
        416 => return Ok(()),
        206 => true,
        200 => false,
        status => return Err(format!("the server answers {status}").into()),
    };
    if !goes_on {
        have = 0;
    }
    let out = OpenOptions::new()
        .create(true)
        .write(true)
        .append(goes_on)
        .truncate(!goes_on)
        .open(part)?;
    write(answer.into_body().into_reader(), out, have, progress).map(|_| ())
}

/// Returns how many bytes there are with the `have` of before.
fn write(mut from: impl Read, mut out: File, mut have: u64, progress: &dyn Fn(u64)) -> Result<u64> {
    let mut buffer = vec![0; 1 << 16];
    loop {
        let read = from.read(&mut buffer)?;
        if read == 0 {
            return Ok(have);
        }
        out.write_all(&buffer[..read])?;
        have += read as u64;
        progress(have);
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn sha256_of(file: &Path) -> Result<String> {
    sha256_from(&mut File::open(file)?)
}

pub fn sha256_from(from: &mut dyn Read) -> Result<String> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        match from.read(&mut buffer)? {
            0 => return Ok(hex(&hash.finalize())),
            read => hash.update(&buffer[..read]),
        }
    }
}
