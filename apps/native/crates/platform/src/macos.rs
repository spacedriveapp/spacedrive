use gpui::{point, px};

use super::Chrome;

pub fn chrome() -> Chrome {
	Chrome {
		transparent_titlebar: true,
		traffic_lights: Some(point(px(12.0), px(13.0))),
		titlebar_height: px(38.0),
		leading_inset: px(80.0),
	}
}
