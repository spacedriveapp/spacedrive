//! Sleep notices from systemd-logind.
//!
//! A delay inhibitor makes logind wait before sleeping, up to its
//! `InhibitDelayMaxUSec` (5 s by default). Closing the inhibitor's file
//! descriptor lets sleep proceed, so it is closed once the flush is done or
//! the budget runs out, and taken again on wake.

use std::time::Duration;

use futures::StreamExt;
use tokio::sync::mpsc;
use tracing::{debug, warn};
use zbus::{zvariant::OwnedFd, Connection, Proxy};

use super::{PowerEvent, SleepNotice};

/// Time kept back from logind's maximum so the inhibitor closes before
/// logind stops waiting on its own.
const MARGIN: Duration = Duration::from_millis(500);

pub(super) fn spawn(tx: mpsc::Sender<PowerEvent>) {
	tokio::spawn(async move {
		if let Err(e) = listen(tx).await {
			warn!(error = %e, "sleep notices from logind are unavailable");
		}
	});
}

async fn inhibit(proxy: &Proxy<'_>) -> zbus::Result<OwnedFd> {
	proxy
		.call(
			"Inhibit",
			&("sleep", "Spacedrive", "Saving worktree snapshots", "delay"),
		)
		.await
}

async fn listen(tx: mpsc::Sender<PowerEvent>) -> zbus::Result<()> {
	let connection = Connection::system().await?;
	let proxy = Proxy::new(
		&connection,
		"org.freedesktop.login1",
		"/org/freedesktop/login1",
		"org.freedesktop.login1.Manager",
	)
	.await?;
	let mut signals = proxy.receive_signal("PrepareForSleep").await?;
	let max: u64 = proxy
		.get_property("InhibitDelayMaxUSec")
		.await
		.unwrap_or(5_000_000);
	let budget = Duration::from_micros(max).saturating_sub(MARGIN);
	let mut inhibitor = Some(inhibit(&proxy).await?);
	debug!(?budget, "holding a logind sleep delay inhibitor");
	while let Some(message) = signals.next().await {
		let starting: bool = match message.body().deserialize() {
			Ok(starting) => starting,
			Err(e) => {
				warn!(error = %e, "unreadable PrepareForSleep signal");
				continue;
			}
		};
		if starting {
			let (notice, done) = SleepNotice::new(budget);
			if tx.send(PowerEvent::WillSleep(notice)).await.is_err() {
				return Ok(());
			}
			let _ = tokio::time::timeout(budget, done).await;
			inhibitor = None;
		} else {
			if inhibitor.is_none() {
				inhibitor = inhibit(&proxy).await.ok();
			}
			if tx.send(PowerEvent::DidWake).await.is_err() {
				return Ok(());
			}
		}
	}
	drop(inhibitor);
	Ok(())
}
