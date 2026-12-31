//! Length-prefixed messages with a size limit
//!
//! A message is a big-endian `u32` length and that many bytes. The length comes
//! from the other side, so it is checked against the limit of the message being
//! read before any buffer exists for it.

use std::io;
use tokio::io::{AsyncRead, AsyncReadExt};

/// Most a buffer reserves before any of its bytes have arrived.
const INITIAL_CAPACITY: usize = 64 * 1024;

/// Read the length of the next message.
pub async fn read_length<R>(recv: &mut R) -> io::Result<usize>
where
	R: AsyncRead + Unpin + ?Sized,
{
	Ok(recv.read_u32().await? as usize)
}

/// Read the `len` bytes of a message that may hold at most `max`.
///
/// The buffer grows with the bytes that arrive, so a length nothing follows
/// costs no more than `INITIAL_CAPACITY`. After an error the stream is no
/// longer at a message boundary and must be closed.
pub async fn read_payload<R>(recv: &mut R, len: usize, max: usize) -> io::Result<Vec<u8>>
where
	R: AsyncRead + Unpin + ?Sized,
{
	if len > max {
		return Err(io::Error::new(
			io::ErrorKind::InvalidData,
			format!("message of {len} bytes exceeds the limit of {max} bytes"),
		));
	}
	let mut payload = Vec::with_capacity(len.min(INITIAL_CAPACITY));
	(&mut *recv)
		.take(len as u64)
		.read_to_end(&mut payload)
		.await?;
	if payload.len() < len {
		return Err(io::Error::new(
			io::ErrorKind::UnexpectedEof,
			format!("stream ended after {} of {len} bytes", payload.len()),
		));
	}
	Ok(payload)
}

/// Read one whole message of at most `max` bytes.
pub async fn read_message<R>(recv: &mut R, max: usize) -> io::Result<Vec<u8>>
where
	R: AsyncRead + Unpin + ?Sized,
{
	let len = read_length(recv).await?;
	read_payload(recv, len, max).await
}

/// In-memory streams and scratch registries for protocol tests.
#[cfg(test)]
pub(crate) mod testing {
	use crate::crypto::key_manager::KeyManager;
	use crate::device::DeviceManager;
	use crate::service::network::device::{
		DeviceInfo, DeviceRegistry, DeviceType, PairingType, SessionKeys,
	};
	use crate::service::network::protocol::ProtocolHandler;
	use crate::service::network::utils::{NetworkIdentity, SilentLogger};
	use iroh::EndpointId;
	use std::pin::Pin;
	use std::sync::{Arc, Mutex};
	use std::task::{Context, Poll};
	use tokio::io::{AsyncRead, AsyncReadExt, ReadBuf};
	use tokio::sync::RwLock;
	use uuid::Uuid;

	/// What a reader was asked for.
	#[derive(Debug, Default, Clone, Copy, PartialEq)]
	pub struct Reads {
		/// Bytes handed out.
		pub bytes: usize,
		/// Largest buffer it was asked to fill.
		pub largest_buffer: usize,
	}

	/// Only the length of a message was read.
	pub const LENGTH_ONLY: Reads = Reads {
		bytes: 4,
		largest_buffer: 4,
	};

	/// The receiving half of a stream, recording how it is read.
	pub struct RecordedReader {
		data: std::io::Cursor<Vec<u8>>,
		reads: Arc<Mutex<Reads>>,
	}

	impl RecordedReader {
		pub fn new(data: Vec<u8>) -> Self {
			Self {
				data: std::io::Cursor::new(data),
				reads: Default::default(),
			}
		}

		pub fn reads(&self) -> Reads {
			*self.reads.lock().unwrap()
		}
	}

	impl AsyncRead for RecordedReader {
		fn poll_read(
			mut self: Pin<&mut Self>,
			cx: &mut Context<'_>,
			buf: &mut ReadBuf<'_>,
		) -> Poll<std::io::Result<()>> {
			let (asked, before) = (buf.remaining(), buf.filled().len());
			let result = Pin::new(&mut self.data).poll_read(cx, buf);
			let mut reads = self.reads.lock().unwrap();
			reads.bytes += buf.filled().len() - before;
			reads.largest_buffer = reads.largest_buffer.max(asked);
			result
		}
	}

	/// `payload` behind its length.
	pub fn frame(payload: &[u8]) -> Vec<u8> {
		let mut framed = (payload.len() as u32).to_be_bytes().to_vec();
		framed.extend(payload);
		framed
	}

	/// A length with only a few bytes behind it.
	pub fn claim(len: usize) -> Vec<u8> {
		let mut framed = (len as u32).to_be_bytes().to_vec();
		framed.extend([0u8; 16]);
		framed
	}

	/// Lengths past `max`: the first one, and the largest a prefix can hold.
	pub fn oversized(max: usize) -> [usize; 2] {
		[max + 1, u32::MAX as usize]
	}

	/// Run a handler over a stream carrying `data` until it closes the stream.
	/// Returns its reply and what it read.
	pub async fn run_stream(
		handler: &dyn ProtocolHandler,
		node: EndpointId,
		data: Vec<u8>,
	) -> (Vec<u8>, Reads) {
		let reader = RecordedReader::new(data);
		let reads = reader.reads.clone();
		let (near, mut far) = tokio::io::duplex(64 * 1024);
		let mut reply = Vec::new();
		let (_, read) = tokio::join!(
			handler.handle_stream(Box::new(near), Box::new(reader), node),
			far.read_to_end(&mut reply),
		);
		read.unwrap();
		let reads = *reads.lock().unwrap();
		(reply, reads)
	}

	/// An empty registry in a scratch folder.
	pub fn registry() -> (Arc<RwLock<DeviceRegistry>>, tempfile::TempDir) {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().to_path_buf();
		let keys = Arc::new(
			KeyManager::new_with_fallback(path.clone(), Some(path.join("device_key"))).unwrap(),
		);
		let devices =
			Arc::new(DeviceManager::init(&path, keys.clone(), Some("local".to_string())).unwrap());
		let registry = DeviceRegistry::new(devices, keys, Arc::new(SilentLogger));
		(Arc::new(RwLock::new(registry)), dir)
	}

	/// Pair a new device and return its ID and node.
	pub async fn pair(registry: &RwLock<DeviceRegistry>) -> (Uuid, EndpointId) {
		let identity = NetworkIdentity::new().await.unwrap();
		let device_id = Uuid::new_v4();
		let info = DeviceInfo {
			device_id,
			device_name: "peer".to_string(),
			device_slug: "peer".to_string(),
			device_type: DeviceType::Desktop,
			os_version: "test".to_string(),
			app_version: "test".to_string(),
			network_fingerprint: identity.network_fingerprint(),
			last_seen: chrono::Utc::now(),
		};
		registry
			.write()
			.await
			.complete_pairing(
				device_id,
				info,
				SessionKeys::from_shared_secret(vec![9; 32]),
				None,
				PairingType::Direct,
				None,
				None,
			)
			.await
			.unwrap();
		(device_id, identity.node_id())
	}

	/// The node of a device that has not finished pairing.
	pub async fn pairing_node(registry: &RwLock<DeviceRegistry>) -> EndpointId {
		let node = unknown_node().await;
		registry
			.write()
			.await
			.start_pairing(
				Uuid::new_v4(),
				node,
				Uuid::new_v4(),
				iroh::EndpointAddr::new(node),
			)
			.unwrap();
		node
	}

	/// A node no registry knows.
	pub async fn unknown_node() -> EndpointId {
		NetworkIdentity::new().await.unwrap().node_id()
	}
}

#[cfg(test)]
mod tests {
	use super::testing::{claim, frame, oversized, RecordedReader, LENGTH_ONLY};
	use super::*;

	const MAX: usize = 200 * 1024;

	#[tokio::test]
	async fn a_message_at_the_limit_is_read_and_the_next_one_follows() {
		let largest = vec![7u8; MAX];
		let mut stream = frame(&largest);
		stream.extend(frame(b"next"));
		stream.extend(frame(b""));
		let mut reader = RecordedReader::new(stream);
		assert_eq!(read_message(&mut reader, MAX).await.unwrap(), largest);
		assert_eq!(read_message(&mut reader, MAX).await.unwrap(), b"next");
		assert_eq!(read_message(&mut reader, MAX).await.unwrap(), b"");
	}

	#[tokio::test]
	async fn a_message_past_the_limit_is_refused_at_its_length() {
		for len in oversized(MAX) {
			let mut reader = RecordedReader::new(claim(len));
			let error = read_message(&mut reader, MAX).await.unwrap_err();
			assert_eq!(error.kind(), io::ErrorKind::InvalidData);
			assert!(error.to_string().contains("exceeds the limit"));
			assert_eq!(reader.reads(), LENGTH_ONLY);
		}
	}

	#[tokio::test]
	async fn a_short_message_reserves_only_what_arrives() {
		let len = 512 * 1024 * 1024;
		let mut reader = RecordedReader::new(claim(len));
		let error = read_message(&mut reader, len).await.unwrap_err();
		assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
		assert!(reader.reads().largest_buffer <= INITIAL_CAPACITY);
	}
}
