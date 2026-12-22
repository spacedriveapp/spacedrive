//! gpui-base 0.7.3 `InputState` / `TextareaState` on gpui-pre 0.3.9, headless.
use gpui::{
    div, px, size, AppContext as _, Context, Entity, EntityInputHandler as _, IntoElement,
    InteractiveElement as _, ParentElement as _, Focusable as _, Render, Context as _, Styled as _, TestAppContext, VisualTestContext, Window,
};
use gpui_base::input::{Input, InputEvent, InputState, Textarea, TextareaState};

struct Root1(Entity<InputState>);
impl Render for Root1 {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size(px(200.)).child(Input::new(&self.0))
    }
}
struct RootN(Entity<TextareaState>);
impl Render for RootN {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size(px(200.)).child(Textarea::new(&self.0))
    }
}

fn single(cx: &mut TestAppContext, f: impl FnOnce(InputState) -> InputState + 'static) -> (Entity<InputState>, VisualTestContext) {
    cx.update(gpui_base::init);
    let mut e = None;
    let w = cx.open_window(size(px(200.), px(200.)), |window, cx| {
        let s = cx.new(|cx| f(InputState::new(window, cx)));
        e = Some(s.clone());
        Root1(s)
    });
    let mut vcx = VisualTestContext::from_window(w.into(), cx);
    let e = e.unwrap();
    vcx.update(|window, cx| e.focus_handle(cx).focus(window, cx));
    vcx.run_until_parked();
    (e, vcx)
}

#[gpui::test]
fn typing_selection_undo(cx: &mut TestAppContext) {
    let (e, mut v) = single(cx, |s| s);
    v.simulate_input("hello");
    assert_eq!(e.read_with(&v, |s, _| s.value().to_string()), "hello");
    v.simulate_keystrokes("shift-left shift-left");
    assert_eq!(e.read_with(&v, |s, _| s.selected_value().to_string()), "lo");
    v.simulate_keystrokes("cmd-a");
    assert_eq!(e.read_with(&v, |s, _| s.selected_value().to_string()), "hello");
    v.simulate_keystrokes("cmd-z");
    assert_eq!(e.read_with(&v, |s, _| s.value().to_string()), "");
    v.simulate_keystrokes("cmd-shift-z");
    assert_eq!(e.read_with(&v, |s, _| s.value().to_string()), "hello");
}

#[gpui::test]
fn clipboard_roundtrip(cx: &mut TestAppContext) {
    let (e, mut v) = single(cx, |s| s);
    v.simulate_input("abc def");
    v.simulate_keystrokes("cmd-a cmd-c");
    assert_eq!(v.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("abc def"));
    v.simulate_keystrokes("cmd-x");
    assert_eq!(e.read_with(&v, |s, _| s.value().to_string()), "");
    v.simulate_keystrokes("cmd-v cmd-v");
    assert_eq!(e.read_with(&v, |s, _| s.value().to_string()), "abc defabc def");
}

#[gpui::test]
fn ime_composition(cx: &mut TestAppContext) {
    let (e, mut v) = single(cx, |s| s);
    e.update_in(&mut v, |s, w, cx| {
        s.replace_and_mark_text_in_range(None, "ni", Some(2..2), w, cx);
        assert!(s.marked_text_range(w, cx).is_some());
        s.replace_and_mark_text_in_range(None, "你", Some(1..1), w, cx);
        assert_eq!(s.marked_text_range(w, cx), Some(0..1));
        s.replace_text_in_range(None, "你", w, cx);
        assert!(s.marked_text_range(w, cx).is_none());
    });
    assert_eq!(e.read_with(&v, |s, _| s.value().to_string()), "你");
    // one composition is one undo step
    v.simulate_keystrokes("cmd-z");
    assert_eq!(e.read_with(&v, |s, _| s.value().to_string()), "");
}

#[gpui::test]
fn password_mask(cx: &mut TestAppContext) {
    let (e, mut v) = single(cx, |s| s.masked(true));
    v.simulate_input("secret");
    v.simulate_keystrokes("cmd-a cmd-c");
    assert!(v.read_from_clipboard().and_then(|c| c.text()).as_deref() != Some("secret"), "masked copy leaked plaintext");
    println!("masked value()={:?} unmask={:?}", e.read_with(&v, |s, _| s.value().to_string()), e.read_with(&v, |s, _| s.unmask_value().to_string()));
}

#[gpui::test]
fn enter_and_escape_events(cx: &mut TestAppContext) {
    let (e, mut v) = single(cx, |s| s);
    let ev = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let ev2 = ev.clone();
    let _sub = v.update(|_window, cx| {
        cx.subscribe(&e, move |_, ev: &InputEvent, _| ev2.borrow_mut().push(match ev { InputEvent::PressEnter{..} => "PressEnter".to_string(), InputEvent::Change => "Change".to_string(), InputEvent::Focus => "Focus".to_string(), InputEvent::Blur => "Blur".to_string() }))
    });
    v.simulate_input("x");
    v.simulate_keystrokes("enter");
    assert!(ev.borrow().iter().any(|s| s.contains("PressEnter")), "{:?}", ev.borrow());
}

/// React `Input` stops keydown propagation (Input.tsx:122-124). Does a parent
/// `on_key_down` see keys that the input consumed?
#[gpui::test]
fn key_propagation(cx: &mut TestAppContext) {
    struct Parent(Entity<InputState>, std::rc::Rc<std::cell::RefCell<Vec<String>>>);
    impl Render for Parent {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let log = self.1.clone();
            div().size(px(200.)).on_key_down(move |ev, _, _| log.borrow_mut().push(ev.keystroke.unparse())).child(Input::new(&self.0))
        }
    }
    cx.update(gpui_base::init);
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut e = None;
    let l2 = log.clone();
    let w = cx.open_window(size(px(200.), px(200.)), |window, cx| {
        let s = cx.new(|cx| InputState::new(window, cx));
        e = Some(s.clone());
        Parent(s, l2)
    });
    let mut v = VisualTestContext::from_window(w.into(), cx);
    let e = e.unwrap();
    v.update(|window, cx| e.focus_handle(cx).focus(window, cx));
    v.run_until_parked();
    v.simulate_keystrokes("a escape enter left cmd-k");
    println!("PARENT SAW (gpui-base): {:?}", log.borrow());
}

#[gpui::test]
fn multiline_and_scroll(cx: &mut TestAppContext) {
    cx.update(gpui_base::init);
    let mut e = None;
    let w = cx.open_window(size(px(200.), px(60.)), |window, cx| {
        let s = cx.new(|cx| TextareaState::new(window, cx));
        e = Some(s.clone());
        RootN(s)
    });
    let mut v = VisualTestContext::from_window(w.into(), cx);
    let e = e.unwrap();
    v.update(|window, cx| e.focus_handle(cx).focus(window, cx));
    v.simulate_input("a");
    for _ in 0..12 { v.simulate_keystrokes("enter"); v.simulate_input("line"); }
    v.run_until_parked();
    v.update(|w, cx| w.draw(cx).clear(cx));
    let off = e.read_with(&v, |s, _| s.scroll_offset());
    println!("multiline scroll offset after 13 lines: {off:?}");
    assert!(off.y != px(0.), "caret not scrolled into view");
    assert_eq!(e.read_with(&v, |s, _| s.value().lines().count()), 13);
}

#[gpui::test]
fn long_value_scroll_and_ellipsis_probe(cx: &mut TestAppContext) {
    let (e, mut v) = single(cx, |s| s);
    v.simulate_input(&"abcdefghij".repeat(20));
    v.update(|w, cx| w.draw(cx).clear(cx));
    let off = e.read_with(&v, |s, _| s.scroll_offset());
    println!("single-line scroll offset after long typing: {off:?}");
    assert!(off.x != px(0.), "caret not scrolled into view");
}

/// Wrapper recipe: a div around the Input that stops keydown reaches the parent
/// no keys (React Input.tsx:122-124 parity).
#[gpui::test]
fn key_propagation_wrapper_stops(cx: &mut TestAppContext) {
    struct P(Entity<InputState>, std::rc::Rc<std::cell::RefCell<Vec<String>>>);
    impl Render for P {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let log = self.1.clone();
            div().size(px(200.)).on_key_down(move |ev, _, _| log.borrow_mut().push(ev.keystroke.unparse()))
                .child(div().on_key_down(|_, _, cx| cx.stop_propagation()).child(Input::new(&self.0)))
        }
    }
    cx.update(gpui_base::init);
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let l2 = log.clone();
    let mut e = None;
    let w = cx.open_window(size(px(200.), px(200.)), |window, cx| {
        let s = cx.new(|cx| InputState::new(window, cx));
        e = Some(s.clone());
        P(s, l2)
    });
    let mut v = VisualTestContext::from_window(w.into(), cx);
    let e = e.unwrap();
    v.update(|window, cx| e.focus_handle(cx).focus(window, cx));
    v.run_until_parked();
    v.simulate_keystrokes("a enter left cmd-k");
    println!("PARENT SAW (wrapped): {:?}", log.borrow());
    assert!(log.borrow().is_empty());
}
