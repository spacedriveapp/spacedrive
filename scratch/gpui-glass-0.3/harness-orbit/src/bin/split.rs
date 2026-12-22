use gpui::*;
struct V;
impl Render for V {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size(px(300.)).bg(rgb(0x2040a0)).child(
            div().size(px(200.)).rounded(px(16.)).bg(hsla(0., 0., 1., 0.15))
                .border_color(backdrop_blur_marker(12.)))
    }
}
fn main() {
    let mut cx = TestAppContext::single();
    let cx = &mut cx;
    let (_v, cx) = cx.add_window_view(|_, _| V);
    cx.run_until_parked();
    let quads = cx.update(|w, _| w.painted_quads());
    let marked = quads.iter().filter(|q| backdrop_blur_sigma(q).is_some()).count();
    println!("TOTAL_QUADS={} MARKED_QUADS={}", quads.len(), marked);
    assert_eq!(marked, 1);
}
