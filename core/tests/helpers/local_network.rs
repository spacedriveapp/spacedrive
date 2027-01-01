//! Networking for the suites that need it, kept off public services.

use iroh_relay::server::{AccessConfig, RelayConfig, Server, ServerConfig};
use sd_core::service::network::core::RELAY_URL_ENV;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::OnceLock;

/// Let this process, and the ones it spawns, start networking through a relay
/// of its own on loopback. mDNS stays on unless `SD_DISABLE_MDNS` is set, so
/// two cores on one host find each other by pairing words alone.
///
/// Call it from the test that orchestrates a suite, before it spawns any role.
/// The relay lives as long as the process.
pub fn allow_networking() {
	static RELAY: OnceLock<String> = OnceLock::new();
	RELAY.get_or_init(|| {
		let (ready, url) = std::sync::mpsc::channel();
		// A runtime of its own, so the relay outlives the test that started it.
		std::thread::spawn(move || {
			let runtime = tokio::runtime::Builder::new_multi_thread()
				.enable_all()
				.build()
				.expect("relay runtime");
			runtime.block_on(async move {
				let relay = Server::spawn(ServerConfig::<(), ()> {
					relay: Some(RelayConfig {
						http_bind_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
						tls: None,
						limits: Default::default(),
						key_cache_capacity: Some(1024),
						access: AccessConfig::Everyone,
					}),
					quic: None,
					metrics_addr: None,
				})
				.await
				.expect("relay server");
				let address = relay.http_addr().expect("relay bound");
				ready.send(format!("http://{address}")).expect("caller");
				std::future::pending::<()>().await;
			});
		});
		let url = url.recv().expect("local relay");
		std::env::set_var(RELAY_URL_ENV, &url);
		std::env::set_var(sd_network_guard::ALLOW_ENV, "1");
		url
	});
}
