// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The keyboard and the clipboard in editing hosts go through the HTML Editing APIs' commands
//! (Input Events Level 2): typing, Backspace, Delete, Enter and paste fire `beforeinput` with the
//! ranges they change, the clipboard events fire, IME composition edits the host, and Ctrl+Z and
//! Ctrl+Y undo and redo.

use std::time::Duration;

use snowlark_net::{NetConfig, NetThread};
use snowlark_page::input::Modifiers;
use snowlark_page::keyboard::{KeyInput, KeyOutcome};
use snowlark_page::{Page, PageOptions, RenderSetup};

fn rendered(net: &NetThread, html: &str) -> Page {
    let mut page = Page::new(PageOptions {
        net: Some(net.client()),
        viewport: (800, 600),
        render: Some(RenderSetup::new().unwrap()),
        ..Default::default()
    });
    page.load_html(html, &url::Url::parse("http://example.test/").unwrap());
    assert!(page.run_until_settled(Duration::from_secs(60)), "settles");
    page
}

fn eval(page: &mut Page, js: &str) -> String {
    match page.eval(js, "test.js") {
        Ok(v) => v,
        Err(e) => panic!("{js}: threw {e}"),
    }
}

fn key(vk: u16, text: Option<char>, mods: Modifiers) -> KeyInput {
    KeyInput {
        vk,
        scan: 0,
        text,
        mods,
        repeat: false,
        paste: None,
        paste_html: None,
    }
}

fn press(page: &mut Page, vk: u16, mods: Modifiers) -> KeyOutcome {
    let k = key(vk, None, mods);
    let out = page.key_down(&k);
    page.key_up(&k);
    out
}

fn type_text(page: &mut Page, s: &str) {
    for c in s.chars() {
        let k = key(c.to_ascii_uppercase() as u16, Some(c), Modifiers::default());
        page.key_down(&k);
        page.key_char(c, &k);
        page.key_up(&k);
    }
}

const NONE: Modifiers = Modifiers {
    ctrl: false,
    shift: false,
    alt: false,
    meta: false,
};
const CTRL: Modifiers = Modifiers {
    ctrl: true,
    shift: false,
    alt: false,
    meta: false,
};

/// Two hosts with the same markup: `a` edited by keys, `b` by `execCommand`.
const TWO_HOSTS: &str = "<div contenteditable id=a></div><div contenteditable id=b></div>\
    <script>var log = [];\
    a.addEventListener('beforeinput', e => log.push(e.inputType + ':' + \
      e.getTargetRanges().map(r => r.startContainer.nodeName + r.startOffset + '-' + \
      r.endContainer.nodeName + r.endOffset).join()));\
    a.addEventListener('input', e => log.push('input:' + e.inputType));\
    function setUp(html, node, offset) {\
      for (const h of [a, b]) { h.innerHTML = html; }\
      a.focus();\
      getSelection().collapse(node(a), offset);\
    }\
    function onB(f) { b.focus(); getSelection().collapse(window.nodeB, window.offB); f(); }\
    </script>";

/// Typing, Backspace, Delete, Enter and Shift+Enter give what the `insertText`, `delete`,
/// `forwardDelete`, `insertParagraph` and `insertLineBreak` commands give.
#[test]
fn editing_keys_run_the_editing_commands() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, TWO_HOSTS);
    // A typed space at the end of a line is the command's no-break space.
    eval(&mut page, "setUp('ab', h => h.firstChild, 2)");
    type_text(&mut page, "c ");
    eval(
        &mut page,
        "b.focus(); getSelection().collapse(b.firstChild, 2);\
         document.execCommand('insertText', false, 'c');\
         document.execCommand('insertText', false, ' ')",
    );
    assert_eq!(eval(&mut page, "a.innerHTML"), "abc&nbsp;");
    assert_eq!(eval(&mut page, "a.innerHTML == b.innerHTML"), "true");
    // Backspace at the start of a list item outdents it, as `delete` does.
    let list = "<ul><li>one</li><li>two</li></ul>";
    eval(
        &mut page,
        &format!("setUp('{list}', h => h.querySelectorAll('li')[1].firstChild, 0)"),
    );
    press(&mut page, 0x08, NONE);
    eval(
        &mut page,
        "b.focus(); getSelection().collapse(b.querySelectorAll('li')[1].firstChild, 0);\
         document.execCommand('delete')",
    );
    assert_eq!(eval(&mut page, "a.innerHTML == b.innerHTML"), "true");
    // Enter in a list item makes a new item.
    eval(
        &mut page,
        &format!("setUp('{list}', h => h.querySelector('li').firstChild, 3)"),
    );
    press(&mut page, 0x0D, NONE);
    assert_eq!(
        eval(&mut page, "a.innerHTML"),
        "<ul><li>one</li><li><br></li><li>two</li></ul>"
    );
    // Delete across a bold boundary.
    eval(&mut page, "setUp('a<b>bc</b>d', h => h.firstChild, 1)");
    press(&mut page, 0x2E, NONE);
    eval(
        &mut page,
        "b.focus(); getSelection().collapse(b.firstChild, 1); document.execCommand('forwardDelete')",
    );
    assert_eq!(eval(&mut page, "a.innerHTML"), "a<b>c</b>d");
    assert_eq!(eval(&mut page, "a.innerHTML == b.innerHTML"), "true");
}

/// Text typed where a deletion removed bold or italic text takes that formatting (links
/// excepted), by key and by `execCommand`.
#[test]
fn typing_after_deleting_formatted_text_keeps_its_formatting() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, TWO_HOSTS);
    eval(
        &mut page,
        "setUp('foo<b>bar</b>baz', h => h, 0);\
         getSelection().selectAllChildren(a.querySelector('b'))",
    );
    press(&mut page, 0x08, NONE);
    assert_eq!(eval(&mut page, "a.innerHTML"), "foobaz");
    type_text(&mut page, "xy");
    assert_eq!(eval(&mut page, "a.innerHTML"), "foo<b>xy</b>baz");
    eval(
        &mut page,
        "b.innerHTML = '<div>abc<i>def</i></div>'; b.focus();\
         const t = b.querySelector('i').firstChild; getSelection().setBaseAndExtent(t, 0, t, 3);\
         document.execCommand('delete'); document.execCommand('insertText', false, 'd')",
    );
    assert_eq!(eval(&mut page, "b.innerHTML"), "<div>abc<i>d</i></div>");
    // A link's text deleted and typed over is the link's again (the states and values the
    // deletion recorded; editing/data/multitest.js: "foo<a href=...>[bar]</a>baz", delete,
    // insertText "a" gives "foo<a href=...>a</a>baz").
    eval(
        &mut page,
        "setUp('x<a href=/>link</a>', h => h, 0);\
         getSelection().selectAllChildren(a.querySelector('a'))",
    );
    press(&mut page, 0x08, NONE);
    type_text(&mut page, "y");
    assert_eq!(eval(&mut page, "a.innerHTML"), "x<a href=\"/\">y</a>");
}

/// `beforeinput` carries the ranges each edit changes, the same ones during and after its
/// dispatch; `input` carries none.
#[test]
fn beforeinput_has_the_target_ranges() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, TWO_HOSTS);
    eval(&mut page, "setUp('abc', h => h.firstChild, 2)");
    press(&mut page, 0x08, NONE);
    press(&mut page, 0x2E, NONE);
    type_text(&mut page, "x");
    assert_eq!(
        eval(&mut page, "log.join('|')"),
        "deleteContentBackward:#text1-#text2|input:deleteContentBackward|\
         deleteContentForward:#text1-#text2|input:deleteContentForward|\
         insertText:#text1-#text1|input:insertText"
    );
    assert_eq!(eval(&mut page, "a.innerHTML"), "ax");
    // Ctrl+Backspace deletes a word.
    eval(&mut page, "setUp('one two', h => h.firstChild, 7)");
    eval(&mut page, "log = []");
    press(&mut page, 0x08, CTRL);
    assert_eq!(eval(&mut page, "a.textContent"), "one\u{a0}");
    assert_eq!(
        eval(&mut page, "log[0]"),
        "deleteWordBackward:#text4-#text7"
    );
    // Ctrl+Delete deletes a word and the collapsed white space after it.
    eval(
        &mut page,
        "setUp('<p>abc def   </p>', h => h.firstChild.firstChild, 4)",
    );
    eval(&mut page, "log = []");
    press(&mut page, 0x2E, CTRL);
    assert_eq!(
        eval(&mut page, "log[0]"),
        "deleteWordForward:#text4-#text10"
    );
}

/// Ctrl+Z undoes typing (one step until the caret moves) and deletes, putting back the very
/// nodes; Ctrl+Y redoes; `historyUndo` and `historyRedo` fire.
#[test]
fn undo_and_redo_of_typing_and_deleting() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, TWO_HOSTS);
    eval(&mut page, "setUp('x<b id=bold>B</b>', h => h, 0)");
    eval(&mut page, "window.bold = a.querySelector('b')");
    type_text(&mut page, "hey");
    assert_eq!(eval(&mut page, "a.innerHTML"), "heyx<b id=\"bold\">B</b>");
    press(&mut page, b'Z' as u16, CTRL);
    assert_eq!(eval(&mut page, "a.innerHTML"), "x<b id=\"bold\">B</b>");
    press(&mut page, b'Y' as u16, CTRL);
    assert_eq!(eval(&mut page, "a.innerHTML"), "heyx<b id=\"bold\">B</b>");
    // Deleting the bold text and undoing it brings back the same element.
    eval(&mut page, "getSelection().selectAllChildren(a)");
    press(&mut page, 0x08, NONE);
    assert_eq!(eval(&mut page, "a.textContent"), "");
    eval(&mut page, "log = []");
    press(&mut page, b'Z' as u16, CTRL);
    assert_eq!(eval(&mut page, "a.innerHTML"), "heyx<b id=\"bold\">B</b>");
    assert_eq!(eval(&mut page, "a.querySelector('b') === bold"), "true");
    assert_eq!(
        eval(&mut page, "log.join('|')"),
        "historyUndo:|input:historyUndo"
    );
    // A canceled historyUndo undoes nothing.
    eval(
        &mut page,
        "a.addEventListener('beforeinput', e => e.preventDefault(), { once: true })",
    );
    press(&mut page, b'Z' as u16, CTRL);
    assert_eq!(eval(&mut page, "a.innerHTML"), "heyx<b id=\"bold\">B</b>");
    // A text control undoes its own edits.
    eval(
        &mut page,
        "document.body.insertAdjacentHTML('beforeend', '<input id=t>'); t.focus()",
    );
    type_text(&mut page, "abc");
    press(&mut page, 0x08, NONE);
    assert_eq!(eval(&mut page, "t.value"), "ab");
    press(&mut page, b'Z' as u16, CTRL);
    assert_eq!(eval(&mut page, "t.value"), "abc");
    press(&mut page, b'Z' as u16, CTRL);
    assert_eq!(eval(&mut page, "t.value"), "");
    press(&mut page, b'Y' as u16, CTRL);
    assert_eq!(eval(&mut page, "t.value"), "abc");
}

/// Ctrl+V fires `paste` with the clipboard's data; unless canceled, `beforeinput`
/// (`insertFromPaste`, with a `dataTransfer`) and the markup goes in sanitized.
#[test]
fn paste_fires_the_clipboard_event_and_sanitizes_markup() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, TWO_HOSTS);
    eval(
        &mut page,
        "setUp('<p>ab</p>', h => h.firstChild.firstChild, 1);\
         window.seen = [];\
         a.addEventListener('paste', e => seen.push(e.constructor.name + ':' + e.isTrusted + ':' +\
           e.clipboardData.getData('text/plain')));\
         a.addEventListener('beforeinput', e => seen.push(e.dataTransfer.getData('text/html')))",
    );
    let mut paste = key(b'V' as u16, None, CTRL);
    paste.paste = Some("bold".into());
    paste.paste_html = Some(
        "<html><body><!--StartFragment--><b onclick=\"x()\">bold</b><script>bad()</script>\
         <a href=\"javascript:bad()\">l</a><!--EndFragment--></body></html>"
            .into(),
    );
    page.key_down(&paste);
    assert_eq!(
        eval(&mut page, "a.innerHTML"),
        "<p>a<b>bold</b><a>l</a>b</p>"
    );
    assert_eq!(eval(&mut page, "seen[0]"), "ClipboardEvent:true:bold");
    assert!(eval(&mut page, "seen[1]").contains("<b onclick"));
    // A canceled paste inserts nothing; the event's data cannot be changed.
    eval(
        &mut page,
        "a.addEventListener('paste', e => { e.clipboardData.setData('text/plain', 'no');\
           window.after = e.clipboardData.getData('text/plain'); e.preventDefault() }, { once: true })",
    );
    page.key_down(&paste);
    assert_eq!(
        eval(&mut page, "a.innerHTML"),
        "<p>a<b>bold</b><a>l</a>b</p>"
    );
    assert_eq!(eval(&mut page, "after"), "bold");
    // Plain text: lines after the first are paragraphs.
    eval(
        &mut page,
        "setUp('<p>ab</p>', h => h.firstChild.firstChild, 1)",
    );
    let mut text = key(b'V' as u16, None, CTRL);
    text.paste = Some("x\r\ny".into());
    page.key_down(&text);
    assert_eq!(eval(&mut page, "a.innerHTML"), "<p>ax</p><p>yb</p>");
    // Where `white-space` keeps line feeds, the lines stay in their paragraph, broken.
    eval(
        &mut page,
        "setUp('<p>ab</p>', h => h.firstChild.firstChild, 1); a.style.whiteSpace = 'pre-wrap'",
    );
    page.key_down(&text);
    assert_eq!(
        eval(
            &mut page,
            "a.querySelectorAll('p').length + ':' + a.textContent"
        ),
        "1:ax\nyb"
    );
    // Into an empty paragraph (its `<br>` the placeholder): one Text node.
    eval(&mut page, "setUp('<p><br></p>', h => h.firstChild, 0)");
    text.paste = Some("abc\ndef\nghi".into());
    page.key_down(&text);
    assert_eq!(eval(&mut page, "a.innerHTML"), "<p>abc\ndef\nghi</p>");
}

/// Ctrl+C fires `copy`: the selection's text and markup go to the clipboard, or, when a listener
/// sets data and cancels it, that data.
#[test]
fn copy_fires_the_clipboard_event() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, "<p id=p>plain <b>bold</b></p>");
    eval(&mut page, "getSelection().selectAllChildren(p)");
    let out = press(&mut page, b'C' as u16, CTRL);
    assert_eq!(out.copy.as_deref(), Some("plain bold"));
    assert_eq!(out.copy_html.as_deref(), Some("plain <b>bold</b>"));
    eval(
        &mut page,
        "document.addEventListener('copy', e => { e.clipboardData.setData('text/plain', 'mine');\
           e.preventDefault() })",
    );
    let out = press(&mut page, b'C' as u16, CTRL);
    assert_eq!(out.copy.as_deref(), Some("mine"));
    assert_eq!(out.copy_html, None);
}

/// An IME composition in an editing host shows its text in place, then commits it, with the
/// composition events and `insertCompositionText`.
#[test]
fn composition_in_an_editing_host() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, TWO_HOSTS);
    eval(
        &mut page,
        "setUp('<p>ab</p>', h => h.firstChild.firstChild, 1); log = [];\
         for (const t of ['compositionstart', 'compositionupdate', 'compositionend'])\
           a.addEventListener(t, e => log.push(t + ':' + e.data))",
    );
    page.composition_start();
    page.composition_update("\u{306b}", 1);
    assert_eq!(eval(&mut page, "a.innerHTML"), "<p>a\u{306b}b</p>");
    page.composition_update("\u{65e5}\u{672c}", 2);
    assert_eq!(eval(&mut page, "a.innerHTML"), "<p>a\u{65e5}\u{672c}b</p>");
    page.composition_commit("\u{65e5}\u{672c}");
    assert_eq!(eval(&mut page, "a.innerHTML"), "<p>a\u{65e5}\u{672c}b</p>");
    type_text(&mut page, "c");
    assert_eq!(eval(&mut page, "a.innerHTML"), "<p>a\u{65e5}\u{672c}cb</p>");
    let log = eval(&mut page, "log.join('|')");
    assert!(log.starts_with("compositionstart:|"), "{log}");
    assert!(log.contains("compositionend:\u{65e5}\u{672c}"), "{log}");
    assert!(log.contains("input:insertCompositionText"), "{log}");
}

/// Space typed in an editing host inserts a space and leaves the page where it is, as in a text
/// field: its key going down is the editor's, not the viewport's scroll. The same holds for a host
/// in a shadow tree, and Space still scrolls when nothing editable has the focus.
#[test]
fn space_in_an_editing_host_does_not_scroll_the_page() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<div style='height:3000px'><div contenteditable id=a>ab</div><p id=p>text</p>\
         <div id=h></div></div><script>\
         const root = h.attachShadow({mode: 'open'});\
         root.innerHTML = '<div contenteditable id=s>xy</div>';\
         function at(host) { host.focus(); getSelection().collapse(host.firstChild, 2); }\
         </script>",
    );
    let shift = Modifiers {
        shift: true,
        ..NONE
    };
    eval(&mut page, "at(a)");
    assert!(!press(&mut page, 0x20, NONE).unhandled, "Space in a host");
    assert!(
        !press(&mut page, 0x20, shift).unhandled,
        "Shift+Space in a host"
    );
    type_text(&mut page, " c");
    assert_eq!(eval(&mut page, "a.textContent"), "ab c");
    eval(&mut page, "at(root.getElementById('s'))");
    assert!(
        !press(&mut page, 0x20, NONE).unhandled,
        "Space in a host in a shadow tree"
    );
    // (`blur()` on the shadow host would not unfocus `s`: HTML's unfocusing steps act on the
    // focused area itself unless the host delegates focus.)
    eval(
        &mut page,
        "root.getElementById('s').blur(); getSelection().removeAllRanges()",
    );
    assert_eq!(
        eval(&mut page, "document.activeElement == document.body"),
        "true"
    );
    assert!(
        press(&mut page, 0x20, NONE).unhandled,
        "Space with nothing editable focused"
    );
}

const SHIFT: Modifiers = Modifiers {
    shift: true,
    ..NONE
};
const ALT: Modifiers = Modifiers { alt: true, ..NONE };
/// AltGr: Windows reports it as Ctrl+Alt.
const ALTGR: Modifiers = Modifiers {
    ctrl: true,
    alt: true,
    ..NONE
};

/// A key that types `c` with `mods` (AltGr+V types `@` on some layouts), as the window sends it:
/// the key going down (with the clipboard for a paste shortcut), the character, the key going up.
fn type_with(page: &mut Page, vk: u16, c: char, mods: Modifiers) {
    let mut k = key(vk, Some(c), mods);
    k.paste = Some("CLIP".into());
    k.paste_html = Some("<b>CLIP</b>".into());
    page.key_down(&k);
    page.key_char(c, &k);
    page.key_up(&k);
}

/// The editing shortcuts are Ctrl with a key and nothing else held (UI Events' modifier keys:
/// AltGr is Ctrl+Alt on Windows, and it types characters): AltGr+V, +X, +C, +Z, +B type their
/// character into an editing host and into a text field, and are not paste, cut, copy, undo or
/// bold.
#[test]
fn altgr_characters_are_typed_not_shortcuts() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<div contenteditable id=a>ab</div><input id=t value=ab>\
         <script>function at(h) { h.focus(); getSelection().collapse(h.firstChild, 2); }</script>",
    );
    eval(&mut page, "at(a)");
    for (vk, c) in [
        (b'V', '@'),
        (b'X', '#'),
        (b'C', '&'),
        (b'Z', '~'),
        (b'B', '{'),
    ] {
        type_with(&mut page, vk as u16, c, ALTGR);
    }
    assert_eq!(eval(&mut page, "a.innerHTML"), "ab@#&amp;~{");
    eval(&mut page, "t.focus(); t.setSelectionRange(2, 2)");
    for (vk, c) in [(b'V', '@'), (b'X', '#'), (b'Z', '~')] {
        type_with(&mut page, vk as u16, c, ALTGR);
    }
    assert_eq!(eval(&mut page, "t.value"), "ab@#~");
    // Ctrl alone still pastes.
    eval(&mut page, "at(a)");
    let mut paste = key(b'V' as u16, None, CTRL);
    paste.paste = Some("CLIP".into());
    page.key_down(&paste);
    assert_eq!(eval(&mut page, "a.textContent"), "abCLIP@#&~{");
}

/// The other modified editing keys of an editing host (the HTML Editing APIs' commands, Input
/// Events' input types): Ctrl+B fires a cancelable `beforeinput` `formatBold` before it bolds;
/// Ctrl+Shift+V pastes the clipboard's text only, as does Ctrl+Alt+Shift+V where it types no
/// character; Ctrl+Shift+B is no shortcut; Alt+Backspace edits nothing.
#[test]
fn modified_editing_keys_in_an_editing_host() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, TWO_HOSTS);
    eval(&mut page, "setUp('abc', h => h.firstChild, 0)");
    eval(
        &mut page,
        "getSelection().setBaseAndExtent(a.firstChild, 0, a.firstChild, 2)",
    );
    press(&mut page, b'B' as u16, CTRL);
    assert_eq!(eval(&mut page, "a.innerHTML"), "<b>ab</b>c");
    assert_eq!(
        eval(&mut page, "log.join('|')"),
        "formatBold:#text0-#text2|input:formatBold"
    );
    eval(
        &mut page,
        "a.addEventListener('beforeinput', e => e.preventDefault(), { once: true });\
         getSelection().selectAllChildren(a)",
    );
    press(&mut page, b'I' as u16, CTRL);
    assert_eq!(eval(&mut page, "a.innerHTML"), "<b>ab</b>c");
    let ctrl_shift = Modifiers {
        ctrl: true,
        shift: true,
        ..NONE
    };
    press(&mut page, b'B' as u16, ctrl_shift);
    assert_eq!(eval(&mut page, "a.innerHTML"), "<b>ab</b>c");
    // Ctrl+Shift+V: the text, without the markup.
    eval(&mut page, "setUp('xy', h => h.firstChild, 1)");
    let mut plain = key(b'V' as u16, None, ctrl_shift);
    plain.paste = Some("bold".into());
    plain.paste_html = Some("<b>bold</b>".into());
    page.key_down(&plain);
    assert_eq!(eval(&mut page, "a.innerHTML"), "xboldy");
    // Ctrl+Alt with a key that types no character (no AltGr character there) is Ctrl: here
    // Ctrl+Alt+Shift+V pastes the text alone.
    eval(&mut page, "setUp('xy', h => h.firstChild, 1)");
    let mut no_char = key(
        b'V' as u16,
        None,
        Modifiers {
            ctrl: true,
            alt: true,
            shift: true,
            meta: false,
        },
    );
    no_char.paste = Some("bold".into());
    no_char.paste_html = Some("<b>bold</b>".into());
    page.key_down(&no_char);
    assert_eq!(eval(&mut page, "a.innerHTML"), "xboldy");
    // Alt+Backspace is the browser's: it edits nothing.
    eval(&mut page, "setUp('', h => h, 0)");
    type_text(&mut page, "hey");
    press(&mut page, 0x08, ALT);
    assert_eq!(eval(&mut page, "a.textContent"), "hey");
}

/// Enter's `keypress` (UI Events: Enter types the character U+000D) comes after `keydown` and
/// before the edit, and canceling it cancels the edit, as canceling `keydown` does: in an editing
/// host, in a `textarea` and for implicit submission. Ctrl+Enter inserts nothing in a host.
#[test]
fn enter_fires_keypress_before_its_edit() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<div contenteditable id=a></div><textarea id=ta></textarea>\
         <form id=f onsubmit='submitted++; return false'><input id=t></form>\
         <script>var log = [], submitted = 0;\
         for (const t of ['keydown', 'keypress', 'beforeinput', 'input', 'keyup'])\
           document.addEventListener(t, e => log.push(e.type +\
             (e.type == 'keypress' ? ':' + e.key + ':' + e.charCode + ':' + e.keyCode : '') +\
             (e.inputType ? ':' + e.inputType : '')));\
         </script>",
    );
    eval(
        &mut page,
        "a.innerHTML = 'ab'; a.focus(); getSelection().collapse(a.firstChild, 1)",
    );
    // (the window sends Enter's key going down and up; its character is the keydown's)
    press(&mut page, 0x0D, NONE);
    assert_eq!(
        eval(&mut page, "log.join('|')"),
        "keydown|keypress:Enter:13:13|beforeinput:insertParagraph|input:insertParagraph|keyup"
    );
    let html = eval(&mut page, "a.innerHTML");
    eval(
        &mut page,
        "log = []; document.addEventListener('keypress', e => e.preventDefault(), { once: true })",
    );
    press(&mut page, 0x0D, NONE);
    assert_eq!(eval(&mut page, "a.innerHTML"), html, "canceled keypress");
    assert_eq!(
        eval(&mut page, "log.join('|')"),
        "keydown|keypress:Enter:13:13|keyup"
    );
    press(&mut page, 0x0D, CTRL);
    assert_eq!(eval(&mut page, "a.innerHTML"), html, "Ctrl+Enter");
    // A textarea and implicit submission.
    eval(
        &mut page,
        "ta.focus(); document.addEventListener('keypress', e => e.preventDefault(), { once: true })",
    );
    press(&mut page, 0x0D, NONE);
    assert_eq!(eval(&mut page, "ta.value"), "");
    press(&mut page, 0x0D, NONE);
    assert_eq!(eval(&mut page, "ta.value"), "\n");
    eval(
        &mut page,
        "t.focus(); document.addEventListener('keypress', e => e.preventDefault(), { once: true })",
    );
    press(&mut page, 0x0D, NONE);
    assert_eq!(eval(&mut page, "submitted"), "0");
    press(&mut page, 0x0D, NONE);
    assert_eq!(eval(&mut page, "submitted"), "1");
    // The '\r' character that follows Enter's keydown is not a second keypress, also as the
    // window sends it: with no key code.
    eval(&mut page, "log = []");
    let k = key(0x0D, Some('\r'), NONE);
    page.key_down(&k);
    page.key_char('\r', &key(0, Some('\r'), NONE));
    page.key_up(&k);
    assert_eq!(
        eval(
            &mut page,
            "log.filter(t => t.startsWith('keypress')).length"
        ),
        "1"
    );
}

/// A host of 200 lines of 20px in a page taller than the viewport.
const TALL_HOST: &str = "<style>body { margin: 0 } div div { height: 20px; font: 16px monospace }</style>\
    <div contenteditable id=a></div><div style='height:2000px'></div><script>\
    for (let i = 0; i < 200; i++) a.insertAdjacentHTML('beforeend', '<div>line ' + i + '</div>');\
    function line() { const n = getSelection().focusNode;\
      return [...a.children].indexOf(n.nodeType == 1 ? n : n.parentNode); }\
    function shown() { const n = getSelection().focusNode; let r;\
      if (n.nodeType == 1) { r = n.getBoundingClientRect(); }\
      else { const g = document.createRange(); g.selectNodeContents(n); r = g.getBoundingClientRect(); }\
      return r.top >= 0 && r.bottom <= innerHeight || 'no: ' + r.top + ' ' + r.bottom + ' ' + scrollY; }\
    </script>";

/// Page Down and Page Up in an editing host move the caret by about a page (Shift extends the
/// selection) and scroll only as that needs; the caret stays in view.
#[test]
fn page_down_and_up_move_the_caret_by_a_page() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, TALL_HOST);
    eval(
        &mut page,
        "a.focus(); getSelection().collapse(a.firstChild.firstChild, 2)",
    );
    assert!(
        !press(&mut page, 0x22, NONE).unhandled,
        "Page Down is the host's"
    );
    let down: i32 = eval(&mut page, "line()").parse().unwrap();
    // (a page of a 600px viewport is 525px: 26 lines)
    assert!((20..=30).contains(&down), "caret on line {down}");
    assert_eq!(eval(&mut page, "shown()"), "true");
    assert_ne!(
        eval(&mut page, "scrollY"),
        "0",
        "the page follows the caret"
    );
    press(&mut page, 0x22, SHIFT);
    assert_eq!(
        eval(
            &mut page,
            &format!("getSelection().anchorNode.parentNode == a.children[{down}]")
        ),
        "true",
        "Shift+Page Down keeps the anchor"
    );
    let extended: i32 = eval(&mut page, "line()").parse().unwrap();
    assert!(extended > down + 15, "focus on line {extended}");
    assert_eq!(eval(&mut page, "shown()"), "true");
    press(&mut page, 0x21, NONE);
    press(&mut page, 0x21, NONE);
    let up: i32 = eval(&mut page, "line()").parse().unwrap();
    assert!(up < 10, "caret back on line {up}");
    assert_eq!(eval(&mut page, "getSelection().isCollapsed"), "true");
    assert_eq!(eval(&mut page, "shown()"), "true");
}

/// The caret is kept in view as keys move it and edit at it (the selection is revealed after each
/// user edit or move): Ctrl+End scrolls the page to the host's end, typing there keeps it in view,
/// and Ctrl+Home scrolls back; in a host that scrolls itself, its own scroll follows.
#[test]
fn the_caret_is_kept_in_view() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, TALL_HOST);
    eval(
        &mut page,
        "a.focus(); getSelection().collapse(a.firstChild.firstChild, 0)",
    );
    press(&mut page, 0x23, CTRL);
    assert_eq!(eval(&mut page, "line()"), "199");
    assert_eq!(eval(&mut page, "shown()"), "true", "Ctrl+End");
    type_text(&mut page, "xyz");
    press(&mut page, 0x0D, NONE);
    press(&mut page, 0x0D, NONE);
    type_text(&mut page, "more");
    assert_eq!(eval(&mut page, "shown()"), "true", "typing at the end");
    press(&mut page, 0x24, CTRL);
    assert_eq!(eval(&mut page, "scrollY"), "0", "Ctrl+Home");
    // A host that scrolls.
    eval(
        &mut page,
        "a.style.height = '100px'; a.style.overflow = 'auto'; scrollTo(0, 0);\
         getSelection().collapse(a.firstChild.firstChild, 0)",
    );
    for _ in 0..10 {
        press(&mut page, 0x28, NONE);
    }
    assert_eq!(eval(&mut page, "line()"), "10");
    let top: f32 = eval(&mut page, "a.scrollTop").parse().unwrap();
    assert!(
        (100.0..=200.0).contains(&top),
        "the host scrolls to its caret: {top}"
    );
    assert_eq!(eval(&mut page, "scrollY"), "0", "the page stays");
}

/// Keys over a `contenteditable=false` island inside a host: an arrow steps over it whole, and
/// Backspace after it deletes it whole (HTML Editing APIs: a non-editable node is deleted, not
/// entered).
#[test]
fn keys_over_a_non_editable_island() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<div contenteditable id=a>a<span contenteditable=false id=i>XY</span>b</div>",
    );
    eval(
        &mut page,
        "a.focus(); getSelection().collapse(a.firstChild, 1)",
    );
    press(&mut page, 0x27, NONE);
    assert_eq!(
        eval(
            &mut page,
            "const s = getSelection(); !i.contains(s.focusNode) && \
             (s.focusNode == a.lastChild || (s.focusNode == a && s.focusOffset == 2))"
        ),
        "true",
        "Right steps over the island"
    );
    press(&mut page, 0x08, NONE);
    assert_eq!(eval(&mut page, "a.innerHTML"), "ab");
}
