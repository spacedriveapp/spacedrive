//! The list view's preview scenes. Both read fixture rows, so neither needs
//! a daemon.

use gpui::{App, AppContext as _};

use sd_native_model::{Selection, VecRowSource};
use sd_native_ui::scene::{Built, Scene};

use super::{local, ListView};

pub fn scenes() -> Vec<Scene> {
	vec![
        Scene {
            name: "list-folder",
            description: "The list view over a folder of fixture rows: a joined range and one more row selected",
            needs_daemon: false,
            build: |_, _, cx| folder(cx),
        },
        Scene {
            name: "list-100k",
            description: "The list view over 100,000 fixture rows, one selected",
            needs_daemon: false,
            build: |_, _, cx| large(cx),
        },
    ]
}

fn folder(cx: &mut App) -> Built {
	show(local::fixture(60), &[2, 3, 4, 7], cx)
}

fn large(cx: &mut App) -> Built {
	show(local::fixture(100_000), &[1], cx)
}

fn show(rows: Vec<sd_native_model::Row>, selected: &[usize], cx: &mut App) -> Built {
	let selection = cx.new(|_| {
		let mut selection = Selection::default();
		for &index in selected {
			if let Some(row) = rows.get(index) {
				selection.ids.insert(row.id);
				selection.anchor = Some(row.id);
				selection.focus = Some(row.id);
			}
		}
		selection
	});
	let source = cx.new(|_| VecRowSource::new(rows));
	let view = cx.new(|cx| ListView::new(source, selection, cx));
	Built::still(view)
}
