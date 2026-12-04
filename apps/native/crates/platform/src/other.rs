use gpui::px;

use super::Chrome;

pub fn chrome() -> Chrome {
	Chrome {
		transparent_titlebar: false,
		traffic_lights: None,
		titlebar_height: px(34.0),
		leading_inset: px(12.0),
	}
}
