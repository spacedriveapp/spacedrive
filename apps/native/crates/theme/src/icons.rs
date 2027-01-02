//! # Icons
//!
//! Every glyph the app draws, one line each. A surface that needs a new icon
//! adds one line to the list below, and the test checks its file is bundled.
//! Paths are Phosphor SVGs under `assets/icons/phosphor/<weight>/`.

macro_rules! icons {
	($($name:ident => $path:literal,)*) => {
		/// A bundled glyph. Draw it with the UI kit's `Glyph`.
		#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
		pub enum Icon {
			$($name,)*
		}

		impl Icon {
			pub const ALL: &'static [Icon] = &[$(Icon::$name,)*];

			/// The asset path gpui loads it from.
			pub const fn path(self) -> &'static str {
				match self {
					$(Icon::$name => $path,)*
				}
			}
		}
	};
}

icons! {
ArrowLeft => "icons/phosphor/regular/arrow-left.svg",
ArrowRight => "icons/phosphor/regular/arrow-right.svg",
ArrowUp => "icons/phosphor/regular/arrow-up.svg",
	Books => "icons/phosphor/regular/books.svg",
CaretDown => "icons/phosphor/regular/caret-down.svg",
CaretRight => "icons/phosphor/regular/caret-right.svg",
CircleNotch => "icons/phosphor/regular/circle-notch.svg",
	GearSix => "icons/phosphor/regular/gear-six.svg",
	HardDrives => "icons/phosphor/regular/hard-drives.svg",
	Info => "icons/phosphor/regular/info.svg",
	MagnifyingGlass => "icons/phosphor/regular/magnifying-glass.svg",
Rows => "icons/phosphor/regular/rows.svg",
SortAscending => "icons/phosphor/regular/sort-ascending.svg",
SquaresFour => "icons/phosphor/regular/squares-four.svg",
WarningCircle => "icons/phosphor/regular/warning-circle.svg",
X => "icons/phosphor/regular/x.svg",
}

#[cfg(test)]
mod tests {
	use gpui::AssetSource as _;

	use super::*;
	use crate::Assets;

	#[test]
	fn every_icon_is_bundled() {
		for icon in Icon::ALL {
			assert!(
				Assets.load(icon.path()).unwrap().is_some(),
				"{icon:?} names {}, which is not under assets/",
				icon.path()
			);
		}
	}
}
