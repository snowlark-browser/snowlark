// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The DOM's selector queries (`matches`, `closest`, `querySelector(All)`, Selectors §17, DOM
//! §4.2.6): each selector list is parsed once per page, and the quick check on each selector's
//! rightmost id, class or type never rules out an element the full match accepts.

use std::time::Duration;

use snowlark_net::{NetConfig, NetThread};
use snowlark_page::{Page, PageOptions, RenderSetup};

fn page(html: &str) -> Page {
    let mut page = Page::new(PageOptions {
        viewport: (800, 600),
        ..Default::default()
    });
    page.load_html(html, &url::Url::parse("http://example.test/").unwrap());
    assert!(page.run_until_settled(Duration::from_secs(60)), "settles");
    page
}

/// A page with style and layout, for computed styles.
fn rendered(html: &str) -> Page {
    let net = NetThread::start(NetConfig::default()).unwrap();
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

/// Selectors 4 §compat: a `::-webkit-` pseudo-element is valid, and user action pseudo-classes may
/// follow it; another pseudo-element may not.
#[test]
fn webkit_pseudo_elements_take_user_action_pseudo_classes() {
    let mut p = page("<!doctype html><span>a</span>");
    assert_eq!(
        eval(
            &mut p,
            "const ok = s => { try { document.querySelectorAll(s); return 1 } catch (e) { return 0 } }; \
             [ok('span::-webkit-x'), ok('span::-webkit-x:hover'), ok('span::-webkit-x:active'), \
              ok('span::-webkit-x::before'), ok('span::-webkitx')].join()"
        ),
        "1,1,1,0,0"
    );
}

/// Selectors 4 §compat: `:-webkit-any()` is `:is()` by another name, in queries and in style.
#[test]
fn webkit_any_is_is() {
    let mut p = rendered(
        "<!doctype html><style>#t:-webkit-any(.a, .b) { color: rgb(1, 2, 3) }</style>         <p id=t class=b>x</p><p class=a>y</p><p>z</p>",
    );
    assert_eq!(
        eval(
            &mut p,
            "[document.querySelectorAll('p:-webkit-any(.a, .b)').length,               CSS.supports('selector(:-webkit-any(a, b))'),               getComputedStyle(document.getElementById('t')).color].join()"
        ),
        "2,true,rgb(1, 2, 3)"
    );
}

/// CSS Scoping 1 §3.2: `:host-context(S)` matches the shadow host when it or an ancestor matches the
/// compound selector S, counts S in its specificity, serializes as written, takes only a compound
/// selector, and restyles the host when an ancestor changes.
#[test]
fn host_context_matches_the_host_or_an_ancestor() {
    let mut p = rendered(
        "<!doctype html><div id=outer><div id=host></div></div><div id=other><div id=host2></div></div>",
    );
    assert_eq!(
        eval(
            &mut p,
            "const css = '<style>:host { color: rgb(1, 1, 1) } :host-context(#other) { color: rgb(3, 3, 3) } \
                          :host-context(.a) { color: rgb(2, 2, 2) }</style>'; \
             for (const h of [host, host2]) h.attachShadow({ mode: 'open' }).innerHTML = css; \
             const c = h => getComputedStyle(h).color; \
             const r = [c(host), c(host2)]; \
             outer.className = 'a'; r.push(c(host), c(host2)); \
             host2.className = 'a'; r.push(c(host2)); \
             outer.className = ''; r.push(c(host)); \
             r.push(host.shadowRoot.querySelector('style').sheet.cssRules[2].selectorText); \
             r.join('|')"
        ),
        // #other is an id: its rule beats .a's whatever the order.
        "rgb(1, 1, 1)|rgb(3, 3, 3)|rgb(2, 2, 2)|rgb(3, 3, 3)|rgb(3, 3, 3)|rgb(1, 1, 1)|:host-context(.a)"
    );
    assert_eq!(
        eval(
            &mut p,
            "['host-context(.a)', 'host-context(div.a)', 'host-context', 'host-context()', \
              'host-context(.a, .b)', 'host-context(.a + .b)', 'host-context(.a .b)'] \
             .map(s => CSS.supports('selector(:' + s + ')')).join()"
        ),
        "true,true,false,false,false,false,false"
    );
}

/// A shadow root whose (adopted) sheets have a `:host-context()` rule goes when its host is removed and
/// collected: a later change of another element restyles without reaching the freed root.
#[test]
fn host_context_rules_go_with_a_freed_shadow_root() {
    let mut p = rendered("<!doctype html><div id=keep></div>");
    assert_eq!(
        eval(
            &mut p,
            "(() => { \
               const sheet = new CSSStyleSheet(); \
               sheet.replaceSync(':host-context(.a) { color: rgb(2, 2, 2) }'); \
               for (let i = 0; i < 2; i++) { \
                 const h = document.body.appendChild(document.createElement('div')); \
                 h.attachShadow({ mode: 'open' }).adoptedStyleSheets = [sheet]; \
               } \
               keep.attachShadow({ mode: 'open' }).adoptedStyleSheets = [sheet]; \
               const r = getComputedStyle(document.body.lastChild).color; \
               for (const h of [...document.body.children].slice(1)) h.remove(); \
               return r; \
             })()"
        ),
        "rgb(0, 0, 0)"
    );
    let before = p.engine().gc_stats().nodes_freed;
    for _ in 0..4 {
        assert!(p.collect_garbage());
    }
    assert!(
        p.engine().gc_stats().nodes_freed > before,
        "the removed hosts were freed"
    );
    // The class change is invalidated against every `:host-context()` rule.
    assert_eq!(
        eval(
            &mut p,
            "document.body.className = 'a'; getComputedStyle(keep).color"
        ),
        "rgb(2, 2, 2)"
    );
}

/// CSS Scoping 1 §3.2, Selectors 4 §3.6: `:host:has(S)` matches the shadow host when a descendant
/// matches S; `:has(S)` alone never matches a featureless host, nor does `:not(:has(S))`.
#[test]
fn host_takes_has_in_its_compound() {
    let mut p = rendered("<!doctype html><div id=host></div>");
    assert_eq!(
        eval(
            &mut p,
            "host.attachShadow({ mode: 'open' }).innerHTML = '<style>               :host:has(.inner) { --a: yes } :host:has(.nope) { --b: yes } :has(.inner) { --c: yes }                :not(:host:has(.nope)) { --d: yes } :not(:has(.inner):host) { --e: yes }</style><span class=inner></span>';              const cs = getComputedStyle(host);              ['--a', '--b', '--c', '--d', '--e'].map(n => cs.getPropertyValue(n).trim() || '-').join()"
        ),
        "yes,-,-,yes,-"
    );
}

/// `:host:has(S)` in a shadow tree's style looks at the elements of the shadow tree, not at the
/// host's light children, and follows their changes.
#[test]
fn host_has_looks_into_the_shadow_tree() {
    let mut p =
        rendered("<!doctype html><div id=host><span class=d></span></div><p class=sib></p>");
    assert_eq!(
        eval(
            &mut p,
            "const r = host.attachShadow({ mode: 'open' });              r.innerHTML = '<style>:host:has(.d) { --x: yes } :host(:has(.d)) { --y: yes } :host:has(~ .sib) { --z: yes } :host(:has(~ .sib)) { --w: yes } :host:has(.d) #t { --u: yes }</style><div id=s></div><i id=t></i>';              const x = () => getComputedStyle(host).getPropertyValue('--x').trim() || '-';              const out = [x()];              r.getElementById('s').className = 'd'; out.push(x());              r.getElementById('s').className = ''; out.push(x());              const e = document.createElement('div'); e.className = 'd'; host.append(e); out.push(x()); out.push(getComputedStyle(host).getPropertyValue('--y').trim()); \n             out.push(getComputedStyle(host).getPropertyValue('--z').trim() || '-', getComputedStyle(host).getPropertyValue('--w').trim());              out.push(getComputedStyle(r.getElementById('t')).getPropertyValue('--u').trim() || '-'); r.getElementById('s').className = 'd'; out.push(getComputedStyle(r.getElementById('t')).getPropertyValue('--u').trim() || '-'); out.join()"
        ),
        "-,yes,-,-,yes,-,yes,-,yes"
    );
}

/// CSS Shadow Parts 1 §4: `:lang()` and `:dir()` may follow `::part()`.
#[test]
fn lang_and_dir_follow_part() {
    let mut p = page("<!doctype html><span>a</span>");
    assert_eq!(
        eval(
            &mut p,
            "['::part(foo):lang(en)', '::part(foo):dir(ltr)', ':lang(en)::part(foo)']              .map(s => CSS.supports('selector(' + s + ')')).join()"
        ),
        "true,true,true"
    );
}

#[test]
fn a_selector_list_is_parsed_once_per_page() {
    let mut p =
        page("<!doctype html><ul class=list><li class=item><span class=label>a</span></ul>");
    let before = p.engine().selector_lists_parsed();
    assert_eq!(
        eval(
            &mut p,
            "const s = document.querySelector('span'); let n = 0; \
             for (let i = 0; i < 100; i++) { \
               if (s.matches('.list .item > .label')) n++; \
               if (s.closest('.list')) n++; \
               if (document.querySelector('ul li .label')) n++; \
               n += document.querySelectorAll('ul li .label').length; \
             } n"
        ),
        "400"
    );
    let parsed = p.engine().selector_lists_parsed() - before;
    assert_eq!(
        parsed, 4,
        "{parsed} lists parsed for 4 distinct selector strings"
    );
    // An invalid list is not kept: it throws every time.
    assert_eq!(
        eval(
            &mut p,
            "let t = 0; for (let i = 0; i < 3; i++) { \
               try { document.querySelector('a[') } catch (e) { if (e.name == 'SyntaxError') t++ } \
             } t"
        ),
        "3"
    );
}

#[test]
fn the_quick_check_keeps_every_match() {
    // Quirks mode: class and id selectors match ASCII case-insensitively.
    let mut p = page(
        "<div id=Main class='A  b'><p class=x>p</p></div>\
         <svg><foreignObject id=fo></foreignObject></svg>",
    );
    for (js, want) in [
        ("document.querySelectorAll('.a').length", "1"),
        ("document.querySelectorAll('.B').length", "1"),
        ("document.querySelectorAll('#main').length", "1"),
        (
            "document.querySelector('p').closest('#MAIN') !== null",
            "true",
        ),
        ("document.querySelector('p').matches('.A .X')", "true"),
        // (a type selector matches an SVG element's mixed-case name as written: only HTML elements
        // compare lowercased)
        ("document.querySelectorAll('foreignObject').length", "1"),
        ("document.querySelectorAll('foreignobject').length", "0"),
        // (a list with a selector that has no key: every element is matched)
        (
            "document.querySelectorAll('.x, :not(div)').length > 1",
            "true",
        ),
        ("document.querySelectorAll('.nothing').length", "0"),
    ] {
        assert_eq!(eval(&mut p, js), want, "{js}");
    }
    // No-quirks mode: case-sensitive, and the quick check does not loosen the match.
    let mut p = page("<!doctype html><div id=Main class=A><p class=x>p</p></div>");
    for (js, want) in [
        ("document.querySelectorAll('.a').length", "0"),
        ("document.querySelectorAll('.A').length", "1"),
        ("document.querySelectorAll('#main').length", "0"),
        (
            "document.querySelector('p').closest('#Main') !== null",
            "true",
        ),
        ("document.querySelector('p').matches('.a .x')", "false"),
    ] {
        assert_eq!(eval(&mut p, js), want, "{js}");
    }
}
