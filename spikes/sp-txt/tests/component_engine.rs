//! gpui-component 0.8.0 `input::InputState` (which wraps gpui-base 0.8.0) on gpui-pre 0.3.9.
use gpui::{div, px, size, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window};
use gpui_component::input::{Input, InputState};

struct Parent(Entity<InputState>, std::rc::Rc<std::cell::RefCell<Vec<String>>>);
impl Render for Parent {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let log = self.1.clone();
        div().size(px(200.)).on_key_down(move |ev, _, _| log.borrow_mut().push(ev.keystroke.unparse())).child(Input::new(&self.0))
    }
}

fn open(cx: &mut TestAppContext, f: impl FnOnce(InputState) -> InputState + 'static) -> (Entity<InputState>, VisualTestContext, std::rc::Rc<std::cell::RefCell<Vec<String>>>) {
    cx.update(gpui_component::init);
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let l2 = log.clone();
    let mut e = None;
    let w = cx.open_window(size(px(200.), px(200.)), |window, cx| {
        let s = cx.new(|cx| f(InputState::new(window, cx)));
        e = Some(s.clone());
        gpui_component::Root::new(cx.new(|_| Parent(s, l2)), window, cx)
    });
    let mut v = VisualTestContext::from_window(w.into(), cx);
    let e = e.unwrap();
    v.update(|window, cx| e.focus_handle(cx).focus(window, cx));
    v.run_until_parked();
    (e, v, log)
}

#[gpui::test]
fn typing_undo_clipboard_propagation(cx: &mut TestAppContext) {
    let (e, mut v, log) = open(cx, |s| s);
    v.simulate_input("hello");
    v.simulate_keystrokes("cmd-a cmd-c");
    assert_eq!(v.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("hello"));
    v.simulate_keystrokes("cmd-z");
    assert_eq!(e.read_with(&v, |s, cx| s.value().to_string()), "");
    v.simulate_keystrokes("escape enter left cmd-k");
    println!("PARENT SAW (gpui-component): {:?}", log.borrow());
}
