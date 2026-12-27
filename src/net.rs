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
    let mut tries = 1;
    while let Err(e) = go_on(url, &part, progress) {
        if tries == TRIES {
            return Err(format!("{url}: {e}").into());
        }
        std::thread::sleep(Duration::from_secs(1 << tries));
        tries += 1;
    }
    let found = sha256_of(&part)?;
    if !found.eq_ignore_ascii_case(sha256) {
        // Not gone on from again: what is wrong may be anywhere in it.
        std::fs::remove_file(&part)?;
        return Err(format!("{url}: what came is not the file expected (SHA-256 {found}); try again").into());
    }
    Ok(std::fs::rename(&part, file)?)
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
    let mut out = OpenOptions::new()
        .create(true)
        .write(true)
        .append(goes_on)
        .truncate(!goes_on)
        .open(part)?;
    let mut from = answer.into_body().into_reader();
    let mut buffer = vec![0; 1 << 16];
    loop {
        let read = from.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        out.write_all(&buffer[..read])?;
        have += read as u64;
        progress(have);
    }
}

pub fn sha256_of(file: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    let mut file = File::open(file)?;
    let mut buffer = vec![0; 1 << 16];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()),
            read => hash.update(&buffer[..read]),
        }
    }
}
