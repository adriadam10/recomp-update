//! What changed of a package that is one file, an AppImage: its list (`NAME.AppImage.files`, which `recomp-update list` writes)
//! has the SHA-256 and the length of each of its chunks. A chunk ends where its own last bytes say so, not at a fixed length, so
//! what moved inside the file is still found in the one that is installed; only the rest is downloaded.
//!
//! How a file is cut is part of the list's format: another way needs another first line.

use crate::{Release, Result, net, parts};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const FIRST_LINE: &str = "recomp-update chunks 1";
/// A chunk is at least this long, some 32 KiB more as a rule, and never longer than `MAX`.
const MIN: usize = 8 * 1024;
const MAX: usize = 256 * 1024;
/// A chunk ends where these bits of the sum of its last 64 bytes are all 0.
const ENDS: u64 = !0 << (64 - 15);
/// Between two chunks that are wanted, as much as this is downloaded too: another question takes longer.
const GAP: u64 = 256 * 1024;

#[derive(Clone, Debug, PartialEq)]
struct Chunk {
    sha256: String,
    at: u64,
    length: u64,
}

/// A number for each byte, as random as they need to be (splitmix64).
const fn numbers() -> [u64; 256] {
    let (mut table, mut i) = ([0; 256], 0);
    while i < 256 {
        let mut x = (i as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        table[i] = x ^ (x >> 31);
        i += 1;
    }
    table
}
static NUMBERS: [u64; 256] = numbers();

/// The length of the first chunk of `bytes`, which are all there is or `MAX` at least.
fn first(bytes: &[u8]) -> usize {
    let mut sum = 0u64;
    for (i, byte) in bytes.iter().enumerate().take(MAX) {
        sum = (sum << 1).wrapping_add(NUMBERS[*byte as usize]);
        if i + 1 >= MIN && sum & ENDS == 0 {
            return i + 1;
        }
    }
    bytes.len().min(MAX)
}

fn cut(file: &Path) -> Result<Vec<Chunk>> {
    let (mut from, mut bytes, mut done, mut at) = (File::open(file)?, Vec::new(), 0, 0);
    let mut chunks = Vec::new();
    loop {
        if bytes.len() - done < MAX {
            bytes.drain(..done);
            done = 0;
            (&mut from).take(4 << 20).read_to_end(&mut bytes)?;
        }
        let length = first(&bytes[done..]);
        if length == 0 {
            return Ok(chunks);
        }
        let sha256 = net::hex(&Sha256::digest(&bytes[done..done + length]));
        chunks.push(Chunk {
            sha256,
            at,
            length: length as u64,
        });
        done += length;
        at += length as u64;
    }
}

/// The list of a file's chunks, for its release.
pub fn list(package: &Path) -> Result<String> {
    let lines = cut(package)?
        .into_iter()
        .map(|chunk| format!("{}\t{}\n", chunk.sha256, chunk.length));
    Ok(format!("{FIRST_LINE}\n{}", lines.collect::<String>()))
}

fn parse(text: &str) -> Result<Vec<Chunk>> {
    let mut lines = text.lines();
    if lines.next() != Some(FIRST_LINE) {
        return Err("the list is of another kind".into());
    }
    let mut at = 0u64;
    lines
        .map(|line| {
            let (sha256, length) = line.split_once('\t').ok_or("the list has a broken line")?;
            let length = length.parse()?;
            let chunk = Chunk {
                sha256: sha256.into(),
                at,
                length,
            };
            at = at.checked_add(length).ok_or("the list has a length that cannot be")?;
            Ok(chunk)
        })
        .collect()
}

/// The pieces of the package, from where to where, that hold what is not in the file there is.
fn spans(chunks: &[Chunk], there: &HashMap<String, Chunk>) -> Vec<(u64, u64)> {
    let mut spans: Vec<(u64, u64)> = Vec::new();
    for chunk in chunks.iter().filter(|chunk| !there.contains_key(&chunk.sha256)) {
        match spans.last_mut() {
            Some(span) if chunk.at <= span.1 + GAP => span.1 = chunk.at + chunk.length,
            _ => spans.push((chunk.at, chunk.at + chunk.length)),
        }
    }
    spans
}

/// The new package in `new`, from the file `old` and what is not in it, downloaded to `place`.
pub fn fetch(release: &Release, old: &Path, place: &Path, new: &Path, progress: &dyn Fn(u64, u64)) -> Result<()> {
    let chunks = parse(&parts::listed(release, place)?)?;
    let there: HashMap<String, Chunk> = cut(old)?.into_iter().map(|chunk| (chunk.sha256.clone(), chunk)).collect();
    let spans = spans(&chunks, &there);
    let total: u64 = spans.iter().map(|(from, to)| to - from).sum();
    parts::worth_it(total, release)?;
    let pieces = place.join("pieces");
    std::fs::create_dir_all(&pieces)?;
    let piece = |(from, to): &(u64, u64)| pieces.join(format!("{from}-{to}"));
    let mut before = 0;
    for span in &spans {
        let length = span.1 - span.0;
        net::piece(&release.url, span.0, length, &piece(span), &|have| progress(before + have, total))?;
        before += length;
    }
    let (mut old, mut out) = (BufReader::new(File::open(old)?), BufWriter::new(File::create(new)?));
    let (mut at, mut next) = (0, spans.iter().peekable());
    for chunk in &chunks {
        if chunk.at < at {
            continue; // it came with the last piece
        }
        if let Some(span) = next.next_if(|span| span.0 == chunk.at) {
            std::io::copy(&mut File::open(piece(span))?, &mut out)?;
            at = span.1;
            continue;
        }
        let same = there.get(&chunk.sha256).ok_or("a chunk is in no piece")?;
        old.seek(SeekFrom::Start(same.at))?;
        std::io::copy(&mut (&mut old).take(chunk.length), &mut out)?;
    }
    out.flush()?;
    drop(out);
    if !net::sha256_of(new)?.eq_ignore_ascii_case(&release.sha256) {
        return Err("what was put together is not the file expected".into());
    }
    Ok(std::fs::remove_dir_all(pieces)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_bytes_are_cut_the_same_way_wherever_they_are() {
        let file = std::env::temp_dir().join(format!("recomp-update-chunks-{}", std::process::id()));
        let of = |bytes: &[u8]| {
            std::fs::write(&file, bytes).unwrap();
            cut(&file).unwrap()
        };
        let mut x = 1u64;
        let noise: Vec<u8> = std::iter::repeat_with(|| {
            x = x.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
            (x >> 56) as u8
        })
        .take(9 << 20)
        .collect();
        let (before, after) = (of(&noise), of(&[b"some more at the start", noise.as_slice()].concat()));
        let same = |chunk: &&Chunk| before.iter().any(|other| other.sha256 == chunk.sha256);
        assert!(after.iter().filter(same).count() + 3 > after.len(), "{} chunks", after.len());
        // An old version cuts its file to compare it with a new one's list: this can never change.
        let ends: Vec<_> = before.iter().take(3).map(|chunk| chunk.at + chunk.length).collect();
        assert_eq!(ends, [15266, 40742, 53383]);
        let long = of(&vec![0; MAX * 2 + 5]);
        assert_eq!(long.iter().map(|chunk| chunk.length).sum::<u64>(), MAX as u64 * 2 + 5);
        assert!(of(b"").is_empty());
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn a_broken_list_is_refused() {
        for text in [
            "",
            "recomp-update files 1\n",
            "recomp-update chunks 1\naa\n",
            "recomp-update chunks 1\naa\t-1\n",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
        let much = format!("{FIRST_LINE}\naa\t{}\naa\t1\n", u64::MAX);
        assert!(parse(&much).is_err());
    }
}
