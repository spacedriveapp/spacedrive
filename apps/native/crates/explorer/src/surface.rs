//! The rows on screen, whether a folder's or a search's: what keys, the
//! marquee, the inspector and Quick Preview act on.

use gpui::{App, Entity, UniformListScrollHandle};
use sd_native_model::adapters::dir::DirSource;
use sd_native_model::adapters::search::SearchSource;
use sd_native_model::{RowSource, Selection};

use crate::ViewGeometry;

#[derive(Clone)]
pub(crate) enum SurfaceSource {
	Folder(Entity<DirSource>),
	Search(Entity<SearchSource>),
}

impl SurfaceSource {
	pub(crate) fn read<'a>(&self, cx: &'a App) -> &'a dyn RowSource {
		match self {
			SurfaceSource::Folder(source) => source.read(cx),
			SurfaceSource::Search(source) => source.read(cx),
		}
	}
}

pub(crate) struct Surface {
	pub(crate) source: SurfaceSource,
	pub(crate) selection: Entity<Selection>,
	pub(crate) geometry: Box<dyn ViewGeometry>,
	pub(crate) scroll: UniformListScrollHandle,
}
