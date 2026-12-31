//! The app's defaults, its storage, and its sources and plugins.

use rune::{El, FileDialogOptions, FileDialogResult, Tx, col, el, row};
use rune_kit::{Kit, SegmentedControl, Switch, TextInput};

use super::{EDGE, button, chip, facts, header, icon_button, icons, primary, quiet, scroll, section, size_label, words};
use crate::app::{Act, Screen, State};
use crate::backup::Why;
use crate::library::count;
use crate::miruro::AudioMode;
use crate::settings::{Appearance, Settings};
use crate::store::ReadMode;

pub fn view(s: &State, k: &Kit) -> El {
    let set = &s.settings;
    let page = col()
        .w_full()
        .max_w(860.0)
        .px(EDGE)
        .pb(40.0)
        .gap(28.0)
        .child(group(
            k,
            "Reading",
            vec![
                choice(
                    k,
                    "Appearance",
                    "Pages are always read on black.",
                    &["System", "Dark", "Light"],
                    [Appearance::System, Appearance::Dark, Appearance::Light],
                    set.appearance,
                    |s| &mut s.appearance,
                ),
                layout(s, k),
                switch(k, "Look for new chapters", "When the app starts, for the series in your library.", set.check_updates, |s| {
                    &mut s.check_updates
                }),
            ],
        ))
        .child(group(k, "Music", vec![line(k, "With a chapter", s.follow().about(), super::music::follow(s, k))]))
        .child(group(
            k,
            "Anime",
            vec![
                choice(
                    k,
                    "Audio",
                    "Whether episodes play subbed or dubbed by default.",
                    &["Sub", "Dub"],
                    [AudioMode::Sub, AudioMode::Dub],
                    set.anime_mode,
                    |s| &mut s.anime_mode,
                ),
                anime_quality(s, k),
                choice(
                    k,
                    "Decode resolution",
                    "Maximum decoded video resolution in the built-in player.",
                    &["720p", "1080p"],
                    [720, 1080],
                    set.anime_max_height,
                    |s| &mut s.anime_max_height,
                ),
                switch(
                    k,
                    "Subtitles on by default",
                    "Start episodes with English subtitles enabled when available.",
                    set.anime_subtitles,
                    |s| &mut s.anime_subtitles,
                ),
                choice(
                    k,
                    "Subtitle size",
                    "Default font size for WebVTT subtitles.",
                    &["Small", "Normal", "Large", "XL"],
                    [14.0, 18.0, 22.0, 26.0],
                    set.anime_sub_size,
                    |s| &mut s.anime_sub_size,
                ),
                switch(
                    k,
                    "Night mode audio",
                    "Balance quiet dialogue and loud action scenes automatically.",
                    set.anime_night_mode,
                    |s| &mut s.anime_night_mode,
                ),
                switch(
                    k,
                    "Auto-skip intros and outros",
                    "Jump past opening and ending themes automatically when skip times are known.",
                    set.anime_auto_skip,
                    |s| &mut s.anime_auto_skip,
                ),
                switch(
                    k,
                    "Auto-play next episode",
                    "Continue straight into the next episode when the current one finishes.",
                    set.anime_auto_next,
                    |s| &mut s.anime_auto_next,
                ),
                choice(
                    k,
                    "Arrow key seek step",
                    "How far Left and Right arrow keys jump during playback.",
                    &["5 s", "10 s", "15 s", "30 s"],
                    [5, 10, 15, 30],
                    set.anime_seek_secs,
                    |s| &mut s.anime_seek_secs,
                ),
                switch(
                    k,
                    "Windows media controls",
                    "Control anime playback with F8, hardware media keys, and the Windows media overlay.",
                    set.anime_media_controls,
                    |s| &mut s.anime_media_controls,
                ),
            ],
        ))
        .child(group(
            k,
            "Downloads",
            vec![
                choice(
                    k,
                    "Download ahead",
                    "Chapters after the one you open that are downloaded along with it.",
                    &["Off", "1", "2", "3", "5"],
                    [0, 1, 2, 3, 5],
                    set.download_ahead,
                    |s| &mut s.download_ahead,
                ),
                switch(k, "Delete what was read", "A downloaded chapter goes once you move on to the next.", set.auto_delete_read, |s| {
                    &mut s.auto_delete_read
                }),
                choice(
                    k,
                    "Chapters at once",
                    "One is kinder to small sites.",
                    &["1", "2"],
                    [1, 2],
                    set.chapters_at_once,
                    |s| &mut s.chapters_at_once,
                ),
                choice(
                    k,
                    "Pages at once",
                    "",
                    &["2", "4", "6", "8"],
                    [2, 4, 6, 8],
                    set.pages_at_once,
                    |s| &mut s.pages_at_once,
                ),
                choice(k, "Tries per page", "", &["1", "3", "5"], [1, 3, 5], set.retries, |s| &mut s.retries),
                choice(
                    k,
                    "Pause between pages",
                    "For sites that block fast readers.",
                    &["None", "0.25 s", "1 s"],
                    [0, 250, 1000],
                    set.delay_ms,
                    |s| &mut s.delay_ms,
                ),
            ],
        ))
        .child(storage(s, k))
        .child(backups(s, k))
        .child(phone(s, k))
        .child(sources(s, k))
        .child(updates(s, k))
        .child(quiet(k, format!("Otaku Tracker {}", env!("CARGO_PKG_VERSION"))));
    col().w_full().h_full().child(header(s, k, "Settings", "", row())).child(scroll(k, "settings", page))
}

fn group(k: &Kit, title: &str, lines: Vec<El>) -> El {
    let mut card = col().w_full().px(18.0).py(4.0).radius(13.0).fill(k.c.surface_base);
    for (n, line) in lines.into_iter().enumerate() {
        if n > 0 {
            card = card.child(el().w_full().h(1.0).fill(k.c.border_muted));
        }
        card = card.child(line);
    }
    col().w_full().gap(10.0).child(section(k, title)).child(card)
}

fn line(k: &Kit, name: &str, about: &str, control: El) -> El {
    let mut names = col().grow(1.0).min_w(0.0).gap(2.0).child(words(name, 13.5, 540.0, k.c.text_base));
    if !about.is_empty() {
        names = names.child(quiet(k, about).wrap());
    }
    row().w_full().min_h(54.0).py(9.0).gap(18.0).items_center().child(names).child(control)
}

fn choice<T: Copy + PartialEq + 'static, const N: usize>(
    k: &Kit,
    name: &'static str,
    about: &str,
    labels: &[&str; N],
    values: [T; N],
    now: T,
    field: fn(&mut Settings) -> &mut T,
) -> El {
    let picked = values.iter().position(|v| *v == now);
    let control = SegmentedControl::new(labels, picked)
        .label(name)
        .fit()
        .on_pick(move |s: &mut State, i: usize, _: &mut Tx| {
            *field(&mut s.settings) = values[i];
            s.save_settings();
        })
        .build(k);
    line(k, name, about, control.key(format!("set-{name}")))
}

fn switch(k: &Kit, name: &'static str, about: &str, on: bool, field: fn(&mut Settings) -> &mut bool) -> El {
    let control = Switch::new(on)
        .standard()
        .label(name)
        .hide_label()
        .on_toggle(move |s: &mut State| {
            let field = field(&mut s.settings);
            *field = !*field;
            s.save_settings();
        })
        .build(k);
    line(k, name, about, control.key(format!("set-{name}")))
}

fn storage(s: &State, k: &Kit) -> El {
    let stats = &s.cache.stats;
    let downloads = rune_kit::Button::new("See downloads")
        .on_press(|s: &mut State| s.tab(Screen::Downloads))
        .build(k)
        .key("see-downloads");
    let clear = rune_kit::Button::new("Clear")
        .disabled(stats.read_cache == 0)
        .on_press(State::clear_read_cache)
        .build(k)
        .key("clear-cache");
    group(
        k,
        "Storage",
        vec![
            line(k, "Downloads", &size_label(stats.downloads), downloads),
            line(k, "Pages kept from reading", &size_label(stats.read_cache), clear),
            choice(
                k,
                "Keep pages for",
                "So going back a chapter needs no connection.",
                &["1 day", "1 week", "1 month"],
                [1, 7, 30],
                s.settings.read_cache_days,
                |s| &mut s.read_cache_days,
            ),
        ],
    )
}

fn sources(s: &State, k: &Kit) -> El {
    let busy = s.plugin_work.is_some();
    let mut lines = vec![
        line(
            k,
            "Sources",
            &format!("{} to choose from", s.sources.iter().filter(|i| s.shows(i)).count()),
            rune_kit::Button::new("Choose")
                .on_press(|s: &mut State| s.go(Screen::Sources))
                .build(k)
                .key("choose-sources"),
        ),
        line(
            k,
            "Update the sources",
            "Sites change often. This gets the newest version of the parsers from their project on GitHub.",
            button("Update", &icons::RELOAD)
                .disabled(busy)
                .on_press(State::update_plugins)
                .build(k)
                .key("update-sources"),
        ),
    ];
    let plugins = s.plugins.iter().flat_map(|p| {
        p.active.iter().map(|p| {
            let id = p.id.clone();
            let about = facts([
                &count(p.sources, "source"),
                if p.builtin { "comes with the app" } else { p.origin.as_str() },
            ]);
            let title = format!("Remove {id}?");
            let control = if p.builtin {
                el()
            } else {
                icon_button(&icons::TRASH, "Remove")
                    .disabled(busy)
                    .on_press(move |s: &mut State| {
                        let body = "Its sources go away. Series you keep from them stay in your library.";
                        s.ask(title.clone(), body, "Remove", Act::RemovePlugin(id.clone()));
                    })
                    .build(k)
            };
            let name = if p.builtin { "Built-in sources" } else { &p.id };
            line(k, name, &about, control).key(format!("plugin-{}", p.id))
        })
    });
    lines.extend(plugins);
    for (id, problem) in s.plugins.iter().flat_map(|p| &p.problems) {
        lines.push(line(k, id, &format!("Couldn't be loaded: {problem}"), el()));
    }
    let add = |s: &mut State| {
        if !s.plugin_from.text.trim().is_empty() {
            // A long address may break after each of its parts.
            let from = s.plugin_from.text.trim().replace('/', "/\u{200b}").replace('\\', "\\\u{200b}");
            s.ask(
                "Install this plugin?",
                format!(
                    "{from}\n\nA plugin is a program that runs on this computer with your rights. Only install \
                     one from people you trust."
                ),
                "Install",
                Act::InstallPlugin,
            );
        }
    };
    let from = TextInput::new(&s.plugin_from)
        .large()
        .width(None)
        .leading_icon(&icons::PLUG)
        .label("Plugin address or file")
        .placeholder("Address or file of a Kotatsu or Futon plugin (.jar)")
        .on_edit(|s: &mut State| &mut s.plugin_from)
        .on_submit(move |s: &mut State, _: &mut Tx| add(s))
        .build(k)
        .key("plugin-from")
        .grow(1.0);
    let file = rune_kit::Button::new("Choose file")
        .on_press_tx(|_: &mut State, tx: &mut Tx| {
            let options = FileDialogOptions { title: "Choose a plugin".into(), ..Default::default() }
                .filter("Plugins", &["jar", "apk", "zip"]);
            tx.open_file(options, |s: &mut State, answer: FileDialogResult, _: &mut Tx| {
                if let Some(path) = s.chosen_path(answer) {
                    s.plugin_from.replace_text(path.to_string_lossy());
                }
            });
        })
        .build(k)
        .key("plugin-file");
    let install = primary("Install")
        .disabled(busy || s.plugin_from.text.trim().is_empty())
        .on_press(add)
        .build(k)
        .key("plugin-install");
    lines.push(
        col()
            .w_full()
            .py(12.0)
            .gap(10.0)
            .child(words("Add a plugin", 13.5, 540.0, k.c.text_base))
            .child(row().w_full().gap(8.0).items_center().child(from).child(file).child(install)),
    );
    group(k, "Sources and plugins", lines)
}

fn layout(s: &State, k: &Kit) -> El {
    let ways = ReadMode::ALL.iter().map(|mode| {
        chip(k, format!("layout-{mode:?}"), mode.label().to_string(), s.settings.mode == *mode)
            .fill(if s.settings.mode == *mode { k.c.text_base } else { k.c.bg_deep })
            .on_press(move |s: &mut State| {
                s.settings.mode = *mode;
                s.save_settings();
            })
    });
    col()
        .w_full()
        .py(12.0)
        .gap(10.0)
        .child(
            col()
                .gap(2.0)
                .child(words("Layout of new series", 13.5, 540.0, k.c.text_base))
                .child(quiet(k, "Each series keeps the one you pick while reading it.")),
        )
        .child(row().w_full().flex_wrap().gaps(6.0, 6.0).children(ways.collect::<Vec<_>>()))
}

fn backups(s: &State, k: &Kit) -> El {
    let now = rune_kit::Button::new("Back up now")
        .on_press(|s: &mut State| s.back_up(Why::Asked))
        .build(k)
        .key("backup-now");
    let folder = rune_kit::Button::new("Change")
        .on_press_tx(|_: &mut State, tx: &mut Tx| {
            let options = FileDialogOptions { title: "Choose a folder for backups".into(), ..Default::default() };
            tx.open_folder(options, |s: &mut State, answer: FileDialogResult, _: &mut Tx| {
                if let Some(path) = s.chosen_path(answer) {
                    s.settings.backup_folder = path.to_string_lossy().into_owned();
                    s.save_settings();
                    s.back_up_if_due();
                }
            });
        })
        .build(k)
        .key("backup-folder");
    let restore = rune_kit::Button::new("Choose backup")
        .on_press_tx(|s: &mut State, tx: &mut Tx| {
            let options = FileDialogOptions {
                title: "Choose a backup of Otaku Tracker".into(),
                directory: Some(s.backup_folder()),
                ..Default::default()
            }
            .filter("Backups", &["zip"]);
            tx.open_file(options, |s: &mut State, answer: FileDialogResult, _: &mut Tx| {
                if let Some(path) = s.chosen_path(answer) {
                    s.ask_restore(path);
                }
            });
        })
        .build(k)
        .key("backup-restore");
    let last = s.last_backup.as_ref().map_or("None made yet.".to_string(), |name| format!("The last one is {name}."));
    group(
        k,
        "Backup",
        vec![
            switch(k, "Back up every day", "When the app starts. The last 14 are kept.", s.settings.backups, |s| {
                &mut s.backups
            }),
            line(k, "Back up", &format!("Library, history, playlists, anime list and settings. {last}"), now),
            // A folder that is synced, such as OneDrive's, keeps them safe from this computer too.
            line(k, "Folder", &s.backup_folder().to_string_lossy().replace('\\', "\\\u{200b}"), folder),
            line(k, "Restore", "Goes back to how things were in a backup.", restore),
        ],
    )
}

fn phone(s: &State, k: &Kit) -> El {
    let choose = rune_kit::Button::new("Choose backup")
        .disabled(s.bringing.is_some())
        .on_press_tx(|_: &mut State, tx: &mut Tx| {
            let options = FileDialogOptions { title: "Choose a backup from your phone".into(), ..Default::default() }
                .filter("Backups", &["zip", "bk"]);
            tx.open_file(options, |s: &mut State, answer: FileDialogResult, _: &mut Tx| {
                if let Some(path) = s.chosen_path(answer) {
                    s.import_backup(path);
                }
            });
        })
        .build(k)
        .key("import-backup");
    let about = "Takes over what you read in Otaku Reader, Futon or Kotatsu. The later place counts, and nothing you read here \
                 is lost. Make the backup in the phone app's settings.";
    group(k, "Phone", vec![line(k, "Catch up with your phone", about, choose)])
}

fn anime_quality(s: &State, k: &Kit) -> El {
    const OPTIONS: [&str; 5] = ["best", "1080p", "720p", "480p", "360p"];
    const LABELS: [&str; 5] = ["Best", "1080p", "720p", "480p", "360p"];
    let now = OPTIONS.iter().position(|q| q.eq_ignore_ascii_case(&s.settings.anime_quality));
    let control = SegmentedControl::new(&LABELS, now)
        .label("Stream quality")
        .fit()
        .on_pick(|s: &mut State, at: usize, _: &mut Tx| {
            s.settings.anime_quality = OPTIONS[at].to_string();
            s.save_settings();
        })
        .build(k);
    line(k, "Stream quality", "Preferred resolution when watching or downloading anime.", control.key("set-anime-quality"))
}

fn updates(s: &State, k: &Kit) -> El {
    let status = s
        .update_status
        .as_deref()
        .unwrap_or("Checks GitHub Releases and downloads only components whose hash changed.");
    let check_btn = button(if s.update_checking { "Checking…" } else { "Check now" }, &icons::RELOAD)
        .disabled(s.update_checking)
        .on_press(|s: &mut State| s.check_for_app_update(true))
        .build(k)
        .key("check-app-update");
    let action = if s.update_ready.is_some() {
        row()
            .gap(8.0)
            .items_center()
            .child(
                primary("Restart now")
                    .on_press(State::restart_for_update)
                    .build(k)
                    .key("settings-update-restart"),
            )
            .child(check_btn)
    } else {
        check_btn
    };
    group(
        k,
        "Updates",
        vec![
            switch(
                k,
                "Automatic updates",
                "Check GitHub on bootup and download changed components automatically.",
                s.settings.auto_update,
                |s| &mut s.auto_update,
            ),
            line(k, "App updates", status, action),
        ],
    )
}
