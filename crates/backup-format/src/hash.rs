//! The Confirmed and Candidate content hashes.
//!
//! Both match `sd_core::domain::content_identity`: the Confirmed hash is
//! plain BLAKE3 over every byte, and the Candidate hash samples large files
//! with the size as a little-endian prefix. They live only inside encrypted
//! file manifests and never in a name, a log line or an API field.

use std::io::{self, Read, Seek, SeekFrom};

use crate::ids::{CandidateHash, ContentHash};

/// Files of this size or smaller are hashed whole for the Candidate hash.
pub const CANDIDATE_WHOLE_FILE_LIMIT: u64 = 100 * 1024;
const HEADER_OR_FOOTER: u64 = 8 * 1024;
const SAMPLE_COUNT: u64 = 4;
const SAMPLE_SIZE: u64 = 10 * 1024;

/// Plain BLAKE3 over every byte the reader yields.
pub fn confirmed_hash(mut reader: impl Read) -> io::Result<ContentHash> {
	let mut hasher = blake3::Hasher::new();
	io::copy(&mut reader, &mut hasher)?;
	Ok(ContentHash(*hasher.finalize().as_bytes()))
}

/// The sampled hash of a file of `size` bytes. An empty file has none.
pub fn candidate_hash(
	mut reader: impl Read + Seek,
	size: u64,
) -> io::Result<Option<CandidateHash>> {
	if size == 0 {
		return Ok(None);
	}
	let mut hasher = blake3::Hasher::new();
	hasher.update(&size.to_le_bytes());
	reader.seek(SeekFrom::Start(0))?;
	if size <= CANDIDATE_WHOLE_FILE_LIMIT {
		let copied = io::copy(&mut (&mut reader).take(size), &mut hasher)?;
		if copied != size {
			return Err(io::ErrorKind::UnexpectedEof.into());
		}
	} else {
		let mut buf = vec![0u8; SAMPLE_SIZE as usize];
		hash_exact(
			&mut reader,
			&mut hasher,
			&mut buf[..HEADER_OR_FOOTER as usize],
		)?;
		let seek_jump = (size - HEADER_OR_FOOTER * 2) / SAMPLE_COUNT;
		let mut position = HEADER_OR_FOOTER;
		for _ in 0..SAMPLE_COUNT {
			reader.seek(SeekFrom::Start(position))?;
			hash_exact(&mut reader, &mut hasher, &mut buf)?;
			position += seek_jump;
		}
		reader.seek(SeekFrom::Start(size - HEADER_OR_FOOTER))?;
		hash_exact(
			&mut reader,
			&mut hasher,
			&mut buf[..HEADER_OR_FOOTER as usize],
		)?;
	}
	let digest = hasher.finalize();
	Ok(Some(CandidateHash(
		digest.as_bytes()[..8].try_into().expect("8 of 32 bytes"),
	)))
}

fn hash_exact(
	reader: &mut impl Read,
	hasher: &mut blake3::Hasher,
	buf: &mut [u8],
) -> io::Result<()> {
	reader.read_exact(buf)?;
	hasher.update(buf);
	Ok(())
}

#[cfg(test)]
mod tests {
	use std::io::Cursor;

	use super::*;

	#[test]
	fn empty_file() {
		assert_eq!(
			confirmed_hash(io::empty()).unwrap().0,
			*blake3::hash(b"").as_bytes()
		);
		assert_eq!(candidate_hash(Cursor::new(Vec::new()), 0).unwrap(), None);
	}

	#[test]
	fn small_file_is_hashed_whole() {
		let data = vec![5u8; 100];
		let mut hasher = blake3::Hasher::new();
		hasher.update(&100u64.to_le_bytes());
		hasher.update(&data);
		let expected: [u8; 8] = hasher.finalize().as_bytes()[..8].try_into().unwrap();
		assert_eq!(
			candidate_hash(Cursor::new(data), 100).unwrap(),
			Some(CandidateHash(expected))
		);
	}
}
