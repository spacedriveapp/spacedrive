//! # Pairing leases
//!
//! A lease lasts as long as the pairing it was taken under. Work done for a
//! paired device checks the registry once, when it starts, and can then outlive
//! the pairing. Streams guarded by a lease fail when the pairing ends, also
//! while they wait, so the code using them cleans up as it does when the other
//! side disconnects. A device that pairs again gets a new lease; the old one
//! stays ended.

use std::{
	future::Future,
	io,
	pin::Pin,
	task::{Context, Poll},
};
use tokio::{
	io::{AsyncRead, AsyncWrite, ReadBuf},
	sync::watch,
};
use uuid::Uuid;

/// Ends every lease taken from it when dropped.
pub(super) struct Pairing(watch::Sender<()>);

impl Pairing {
	pub(super) fn new() -> Self {
		Self(watch::channel(()).0)
	}

	pub(super) fn lease(&self, device_id: Uuid) -> PairingLease {
		PairingLease {
			device_id,
			pairing: self.0.subscribe(),
		}
	}
}

/// Proof that a device was paired, and a way to notice when it no longer is.
#[derive(Debug, Clone)]
pub struct PairingLease {
	device_id: Uuid,
	pairing: watch::Receiver<()>,
}

impl PairingLease {
	pub fn device_id(&self) -> Uuid {
		self.device_id
	}

	pub fn is_active(&self) -> bool {
		self.pairing.has_changed().is_ok()
	}

	/// Wait until the pairing ends.
	pub fn ended(&self) -> impl Future<Output = ()> + Send + 'static {
		let mut pairing = self.pairing.clone();
		async move { while pairing.changed().await.is_ok() {} }
	}

	/// Run `work`, and drop it with an error if the pairing ends first.
	pub async fn while_paired<T>(&self, work: impl Future<Output = T>) -> io::Result<T> {
		tokio::select! {
			biased;
			_ = self.ended() => Err(no_longer_paired()),
			done = work => Ok(done),
		}
	}

	/// Make `stream` fail once the pairing ends.
	pub fn guard<S>(&self, stream: S) -> Guarded<S> {
		Guarded {
			stream,
			ended: Some(Box::pin(self.ended())),
		}
	}
}

fn no_longer_paired() -> io::Error {
	io::Error::new(
		io::ErrorKind::ConnectionAborted,
		"the device is no longer paired",
	)
}

/// A stream that fails once the pairing it serves has ended.
pub struct Guarded<S> {
	stream: S,
	/// `None` after the pairing ended.
	ended: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
}

impl<S> Guarded<S> {
	pub fn get_mut(&mut self) -> &mut S {
		&mut self.stream
	}

	fn check(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
		if let Some(ended) = &mut self.ended {
			if ended.as_mut().poll(cx).is_pending() {
				return Ok(());
			}
			self.ended = None;
		}
		Err(no_longer_paired())
	}
}

impl<S: AsyncRead + Unpin> AsyncRead for Guarded<S> {
	fn poll_read(
		mut self: Pin<&mut Self>,
		cx: &mut Context<'_>,
		buf: &mut ReadBuf<'_>,
	) -> Poll<io::Result<()>> {
		self.check(cx)?;
		Pin::new(&mut self.stream).poll_read(cx, buf)
	}
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Guarded<S> {
	fn poll_write(
		mut self: Pin<&mut Self>,
		cx: &mut Context<'_>,
		buf: &[u8],
	) -> Poll<io::Result<usize>> {
		self.check(cx)?;
		Pin::new(&mut self.stream).poll_write(cx, buf)
	}

	fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
		self.check(cx)?;
		Pin::new(&mut self.stream).poll_flush(cx)
	}

	fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
		Pin::new(&mut self.stream).poll_shutdown(cx)
	}
}
