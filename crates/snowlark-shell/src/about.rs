// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The About page (`snowlark://settings/help`): which build this is, for a user and for a bug report.
//!
//! Like the settings page it is an ordinary document the tab renders; a web page cannot reach it
//! (its navigations to `snowlark:` addresses are dropped).

use snowlark_net::Url;

use crate::settings::{escape_html, Settings};
use crate::update::Status;

/// The About page's address (as `chrome://settings/help`).
pub const ABOUT_PAGE: &str = "snowlark://settings/help";

/// The application icon, as a page shows it.
pub(crate) const ICON: &str = include_str!("../../snowlark/res/snowlark.svg");

/// The browser's version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The short hash of the commit this build comes from; empty outside a git checkout.
pub const COMMIT: &str = env!("SNOWLARK_GIT_COMMIT");
/// The date of that commit (`YYYY-MM-DD`); empty outside a git checkout.
pub const COMMIT_DATE: &str = env!("SNOWLARK_GIT_DATE");
/// When this build was made (`YYYY-MM-DD HH:MM UTC`).
pub const BUILD_TIME: &str = env!("SNOWLARK_BUILD_TIME");

/// Whether a tab's address is the settings page, not the About page beside it.
pub fn is_settings_tab(url: &str) -> bool {
    url.starts_with("snowlark://settings") && !url.starts_with(ABOUT_PAGE)
}

/// Whether `url` is the About page.
pub fn is_about_url(url: &Url) -> bool {
    url.scheme() == "snowlark"
        && url.host_str() == Some("settings")
        && url.path().trim_end_matches('/') == "/help"
}

/// The version line: `Version 0.1.0 (f058075) (64-bit)`.
pub fn version_line() -> String {
    let build = if COMMIT.is_empty() {
        String::new()
    } else {
        format!(" ({COMMIT})")
    };
    let bits = usize::BITS;
    format!("Version {VERSION}{build} ({bits}-bit)")
}

/// The About page's content, shown in the settings page's layout (its "About Snowlark" category).
/// `update` is where a check for updates asked for here stands; `incognito` that the page is an
/// Incognito window's.
pub fn about_card(settings: &Settings, update: &Status, incognito: bool) -> String {
    let row = |name: &str, value: &str| {
        format!("<tr><th>{name}</th><td>{}</td></tr>", escape_html(value))
    };
    let mut rows = String::new();
    if !COMMIT.is_empty() {
        rows += &row("Commit", &format!("{COMMIT} ({COMMIT_DATE})"));
    }
    rows += &row("Built", BUILD_TIME);
    rows += &row("JavaScript", &format!("V8 {}", snowlark_js::v8_version()));
    rows += &row("User agent", &settings.user_agent_setting().header_value());
    format!(
        "<div class=card><div class=about-head>{icon}<div><h2>Snowlark</h2><p id=version>{version}</p></div></div><table class=about>{rows}</table><p class=links><a href='{credits_page}'>Credits</a></p></div>{updates}",
        icon = ICON.trim(),
        version = escape_html(&version_line()),
        credits_page = crate::credits::CREDITS_PAGE,
        updates = updates_card(
            settings,
            crate::update::own_release().as_deref(),
            update,
            incognito
        ),
    )
}

/// The "Check for updates" button: a form that asks the window for a check
/// (`checkUpdate`, [`crate::browser`]'s `apply_settings`). `enabled` is whether it can be pressed.
fn check_button(enabled: bool) -> String {
    use crate::settings::{form, Category};
    format!(
        "<p class=check>{at}<button name=checkUpdate value=1{off}>Check for updates</button></form></p>",
        at = form(Category::About),
        off = if enabled { "" } else { " disabled" },
    )
}

/// What the page says of a check by hand, in plain words (HTML). `own` is the release this build is.
fn status_line(status: &Status, own: &str) -> String {
    let own = escape_html(own);
    match status {
        Status::Idle => format!("This build is release {own}."),
        Status::Checking => "Checking for updates…".to_owned(),
        Status::UpToDate => format!("Snowlark is up to date: {own} is the newest release."),
        Status::Staged { name } => format!(
            "Release {} is downloaded. Restart Snowlark to use it.",
            escape_html(name)
        ),
        Status::CannotWrite { name, page } => {
            let link = if crate::update::feed::is_https_or_local(page) {
                format!(
                    " Download it from <a href='{}'>its page</a>.",
                    escape_html(page)
                )
            } else {
                String::new()
            };
            format!(
                "Release {} is available, but this copy of Snowlark cannot replace itself (its folder cannot be written to).{link}",
                escape_html(name)
            )
        }
        Status::Failed(reason) => escape_html(&failure_words(reason)),
    }
}

/// A failed check's reason, as a sentence a user can act on.
fn failure_words(reason: &str) -> String {
    use crate::update::LIST_UNREACHED;
    if let Some(why) = reason.strip_prefix(LIST_UNREACHED) {
        format!(
            "Snowlark could not reach github.com to ask for new releases ({why}). Check that you are online, then try again."
        )
    } else if reason.starts_with("the checksum") {
        format!("The newest release was not downloaded: it has no usable checksum file ({reason}).")
    } else {
        format!("The check failed: {reason}.")
    }
}

/// The updates card: the switch (`updateCheck`) and the button, in a build that updates (`own` is
/// its release); a line saying it does not, and the button off, in one that does not.
fn updates_card(
    settings: &Settings,
    own: Option<&str>,
    status: &Status,
    incognito: bool,
) -> String {
    use crate::settings::{checked, form, setting, Category};
    let Some(own) = own else {
        return format!(
            "<div class=card id=updates><h2>Updates</h2>{}<p class=hint>This build is not a release, so it does not check for new versions.</p></div>",
            check_button(false)
        );
    };
    let line = if incognito {
        "Updates are not checked from an Incognito window.".to_owned()
    } else {
        status_line(status, own)
    };
    format!(
        "<div class=card id=updates><h2>Updates</h2>{at}<input type=hidden name=updateCheck value=0>{switch}</form>\
{button}<p class=hint id=update-status role=status>{line}</p>\
<p class=hint>Once a day, Snowlark asks github.com for the list of its releases (nothing else is sent) and downloads a newer one, checked against its published checksum and signature. It is used the next time Snowlark starts.</p></div>",
        at = form(Category::About),
        switch = setting(
            "Check for new versions",
            "",
            &format!(
                "<input type=checkbox name=updateCheck value=1{} onchange='this.form.submit()'>",
                checked(settings.update_check == Some(true))
            )
        ),
        button = check_button(!incognito && *status != Status::Checking),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_says_which_build_this_is() {
        let html = about_card(&Settings::default(), &Status::Idle, false);
        assert!(html.contains(&format!("Version {VERSION}")));
        assert!(html.contains(&format!("V8 {}", snowlark_js::v8_version())));
        assert!(
            BUILD_TIME.ends_with(" UTC") && BUILD_TIME.len() == 20,
            "{BUILD_TIME}"
        );
        assert!(html.contains(BUILD_TIME));
        assert!(html.contains("<a href='snowlark://credits/'>Credits</a>"));
    }

    #[test]
    fn the_version_line_names_the_commit_when_there_is_one() {
        let line = version_line();
        assert!(line.starts_with(&format!("Version {VERSION}")), "{line}");
        assert!(line.ends_with(&format!("({}-bit)", usize::BITS)), "{line}");
        assert!(line.contains(COMMIT), "{line}");
    }

    #[test]
    fn a_release_shows_the_updates_switch_as_the_setting_is() {
        let mut s = Settings::default();
        let card = |s: &Settings| updates_card(s, Some(OWN), &Status::Idle, false);
        let off = card(&s);
        assert!(off.contains("name=updateCheck value=1 onchange"), "{off}");
        s.update_check = Some(true);
        assert!(card(&s).contains("name=updateCheck value=1 checked"));
        // (the switch submits to the settings and comes back here)
        assert!(off.contains("name=at value=help"));
        let dev = updates_card(&s, None, &Status::Idle, false);
        assert!(!dev.contains("name=updateCheck") && dev.contains("not a release"));
        // The form's answer is the setting.
        assert!(s.apply_query("at=help&updateCheck=0"));
        assert_eq!(s.update_check, Some(false));
        assert!(s.apply_query("at=help&updateCheck=0&updateCheck=1"));
        assert_eq!(s.update_check, Some(true));
    }

    const OWN: &str = "snowlark-preview-2026-11-22-c1cb0259";
    const NEXT: &str = "snowlark-preview-2026-11-24-0123abcd";

    fn card_for(status: &Status) -> String {
        updates_card(&Settings::default(), Some(OWN), status, false)
    }

    /// The button the page has: its form asks the window for a check; on or off.
    fn button(html: &str) -> &str {
        let at = html.find("<button name=checkUpdate").expect("a button");
        &html[at..at + html[at..].find("</button>").unwrap()]
    }

    #[test]
    fn the_button_asks_for_a_check_and_says_in_place_how_it_went() {
        let idle = card_for(&Status::Idle);
        assert_eq!(
            button(&idle),
            "<button name=checkUpdate value=1>Check for updates"
        );
        // (the form comes back to this page)
        assert!(idle.contains("name=at value=help"), "{idle}");
        assert!(
            idle.contains(&format!("This build is release {OWN}.")),
            "{idle}"
        );

        let checking = card_for(&Status::Checking);
        assert!(button(&checking).contains(" disabled"), "{checking}");
        assert!(checking.contains("Checking for updates"), "{checking}");

        let up = card_for(&Status::UpToDate);
        assert!(!button(&up).contains("disabled"));
        assert!(
            up.contains(&format!("up to date: {OWN} is the newest")),
            "{up}"
        );

        let staged = card_for(&Status::Staged { name: NEXT.into() });
        assert!(
            staged.contains(&format!("Release {NEXT} is downloaded. Restart Snowlark")),
            "{staged}"
        );

        let hand = card_for(&Status::CannotWrite {
            name: NEXT.into(),
            page: "https://github.com/snowlark-browser/snowlark/releases/tag/x".into(),
        });
        assert!(hand.contains("cannot replace itself"), "{hand}");
        assert!(
            hand.contains("<a href='https://github.com/snowlark-browser/snowlark/releases/tag/x'>"),
            "{hand}"
        );
        // (a page that is not https is no link)
        let odd = card_for(&Status::CannotWrite {
            name: NEXT.into(),
            page: "javascript:alert(1)".into(),
        });
        assert!(!odd.contains("<a href='javascript"), "{odd}");
    }

    #[test]
    fn a_failure_is_said_in_plain_words() {
        let offline = card_for(&Status::Failed(format!(
            "{}dns error",
            crate::update::LIST_UNREACHED
        )));
        assert!(
            offline.contains("could not reach github.com to ask for new releases (dns error)"),
            "{offline}"
        );
        let sums = card_for(&Status::Failed("the checksum: HTTP 404".into()));
        assert!(
            sums.contains("has no usable checksum file (the checksum: HTTP 404)"),
            "{sums}"
        );
        let other = card_for(&Status::Failed("the zip has no snowlark.exe".into()));
        assert!(
            other.contains("The check failed: the zip has no snowlark.exe."),
            "{other}"
        );
        // (what the failure says is text, not markup)
        let markup = card_for(&Status::Failed("<b>x</b>".into()));
        assert!(!markup.contains("<b>x"), "{markup}");
        assert!(!button(&offline).contains("disabled"));
    }

    #[test]
    fn a_build_that_is_not_a_release_has_the_button_off() {
        let dev = updates_card(&Settings::default(), None, &Status::Idle, false);
        assert!(button(&dev).contains(" disabled"), "{dev}");
        assert!(dev.contains("This build is not a release, so it does not check for new versions."));
        // An Incognito window does not check either.
        let incognito = updates_card(&Settings::default(), Some(OWN), &Status::Idle, true);
        assert!(button(&incognito).contains(" disabled"), "{incognito}");
        assert!(
            incognito.contains("not checked from an Incognito window"),
            "{incognito}"
        );
    }

    /// With `SNOWLARK_ABOUT_DUMP=<folder>`: the About page in each state of the updates card, as
    /// files to render by hand (`--render file:///...`).
    #[test]
    fn dump_the_about_page_states() {
        let Some(dir) = std::env::var_os("SNOWLARK_ABOUT_DUMP") else {
            return;
        };
        let page = crate::settings::settings_html(
            &Settings::default(),
            false,
            &crate::settings::PageInfo {
                category: Some(crate::settings::Category::About),
                ..Default::default()
            },
        );
        let start = page.find("<div class=card id=updates>").unwrap();
        let end = start + page[start..].find("</div>").unwrap() + "</div>".len();
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let states = [
            ("idle", Status::Idle),
            ("checking", Status::Checking),
            ("up-to-date", Status::UpToDate),
            ("staged", Status::Staged { name: NEXT.into() }),
            (
                "cannot-write",
                Status::CannotWrite {
                    name: NEXT.into(),
                    page: "https://github.com/snowlark-browser/snowlark/releases".into(),
                },
            ),
            (
                "offline",
                Status::Failed(format!("{}dns error", crate::update::LIST_UNREACHED)),
            ),
            (
                "no-checksum",
                Status::Failed("the checksum: HTTP 404".into()),
            ),
        ];
        let write = |name: &str, card: String| {
            let html = format!("{}{card}{}", &page[..start], &page[end..]);
            std::fs::write(dir.join(format!("{name}.html")), html).unwrap();
        };
        for (name, status) in states {
            write(name, card_for(&status));
        }
        write(
            "not-a-release",
            updates_card(&Settings::default(), None, &Status::Idle, false),
        );
        write(
            "incognito",
            updates_card(&Settings::default(), Some(OWN), &Status::Idle, true),
        );
    }

    #[test]
    fn only_the_help_address_is_the_about_page() {
        let about = |u: &str| is_about_url(&Url::parse(u).unwrap());
        assert!(about("snowlark://settings/help"));
        assert!(about("snowlark://settings/help/"));
        assert!(!about("snowlark://settings/"));
        assert!(!about("snowlark://settings/apply?theme=dark"));
        assert!(!about("https://settings/help"));
        assert!(is_settings_tab("snowlark://settings/#blocking"));
        assert!(!is_settings_tab(ABOUT_PAGE));
        assert!(!is_settings_tab("https://example.com/"));
    }
}
