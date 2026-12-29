//! The app's icons, drawn on a 16-point grid in the colour of what they sit in.

use rune::Icon;

macro_rules! icons {
    ($($name:ident = $body:expr;)*) => {
        $(pub static $name: Icon = Icon {
            name: stringify!($name),
            view: 16.0,
            body: concat!(
                r#"<g stroke="currentColor" stroke-width="1.35" stroke-linecap="round" "#,
                r#"stroke-linejoin="round" fill="none">"#, $body, "</g>"
            ),
        };)*
    };
}

icons! {
    HOME = r#"<path d="M2.6 7.4 8 2.8l5.4 4.6v5.3a.7.7 0 0 1-.7.7H9.8V9.6H6.2v3.8H3.3a.7.7 0 0 1-.7-.7z"/>"#;
    LIBRARY = r#"<path d="M2.8 3v10M5.8 3v10"/><path d="m8.6 3.5 2.2-.6 2.5 9.6-2.2.6z"/>"#;
    BROWSE = r#"<circle cx="8" cy="8" r="5.5"/><path d="M10.3 5.7 9 9l-3.3 1.3L7 7z"/>"#;
    ANIME = r#"<rect x="2.4" y="3.2" width="11.2" height="7.8" rx="1.3"/><path d="M5.5 13.3h5"/><path d="M7 5.6v3l2.5-1.5z"/>"#;
    HISTORY = r#"<path d="M2.6 8a5.4 5.4 0 1 0 1.7-3.9L2.6 5.6"/><path d="M2.6 2.9v2.7h2.7M8 5.2V8l2 1.3"/>"#;
    DOWNLOAD = r#"<path d="M8 2.7v6.6M5.3 6.8 8 9.5l2.7-2.7M2.9 11v1.6a.8.8 0 0 0 .8.8h8.6a.8.8 0 0 0 .8-.8V11"/>"#;
    SETTINGS = r#"<path d="M2.6 4.8h6M12 4.8h1.4M2.6 11.2H4M7.4 11.2h6"/><circle cx="10.3" cy="4.8" r="1.7"/><circle cx="5.7" cy="11.2" r="1.7"/>"#;
    SEARCH = r#"<circle cx="7.1" cy="7.1" r="4.3"/><path d="m10.3 10.3 3 3"/>"#;
    BACK = r#"<path d="M9.8 3.6 5.4 8l4.4 4.4"/>"#;
    RELOAD = r#"<path d="M13.2 8a5.2 5.2 0 1 1-1.6-3.8l1.6 1.5"/><path d="M13.2 2.9v2.8h-2.8"/>"#;
    OUTSIDE = r#"<path d="M9.4 2.9h3.7v3.7M13 3 7.6 8.4M11.4 9.4v2.9a.8.8 0 0 1-.8.8H3.7a.8.8 0 0 1-.8-.8V5.4a.8.8 0 0 1 .8-.8h2.9"/>"#;
    INFO = r#"<circle cx="8" cy="8" r="5.5"/><path d="M8 7.4v3.3M8 5.2v.1"/>"#;
    WARNING = r#"<path d="M8 2.9 14 13H2z"/><path d="M8 6.8v2.9M8 11.4v.1"/>"#;
    PIN = r#"<path d="M8 2.6 9.7 6l3.7.5-2.7 2.6.7 3.7L8 11l-3.4 1.8.7-3.7L2.6 6.5 6.3 6z"/>"#;
    PINNED = r#"<path fill="currentColor" d="M8 2.6 9.7 6l3.7.5-2.7 2.6.7 3.7L8 11l-3.4 1.8.7-3.7L2.6 6.5 6.3 6z"/>"#;
    CHECK = r#"<path d="m3.4 8.4 3 3 6.2-6.6"/>"#;
    CHECK_ALL = r#"<path d="m1.8 8.6 2.6 2.6 5.2-5.6M7.6 10.6l.8.6 5.6-5.8"/>"#;
    CLOSE = r#"<path d="m4 4 8 8M12 4l-8 8"/>"#;
    TRASH = r#"<path d="M3 4.6h10M6.3 4.4V3h3.4v1.4M4.3 4.8l.5 8.2h6.4l.5-8.2M6.8 7.2v3.4M9.2 7.2v3.4"/>"#;
    PAUSE = r#"<path d="M5.8 3.6v8.8M10.2 3.6v8.8"/>"#;
    PLAY = r#"<path fill="currentColor" d="M5.2 3.4v9.2L12.4 8z"/>"#;
    TOP = r#"<path d="M3.4 3h9.2M8 13V6M5.2 8.6 8 5.8l2.8 2.8"/>"#;
    PLUS = r#"<path d="M8 3.2v9.6M3.2 8h9.6"/>"#;
    MINUS = r#"<path d="M3.2 8h9.6"/>"#;
    SWAP = r#"<path d="M3 5.6h9.4M9.8 3l2.6 2.6-2.6 2.6M13 10.6H3.6M6.2 8 3.6 10.6l2.6 2.6"/>"#;
    SELECT = r#"<rect x="2.7" y="2.7" width="10.6" height="10.6" rx="2"/><path d="m5.4 8.2 1.9 1.9 3.4-3.8"/>"#;
    BOX = r#"<rect x="2.7" y="2.7" width="10.6" height="10.6" rx="2"/>"#;
    SORT = r#"<path d="M4.9 3v10M2.8 10.9 4.9 13 7 10.9M11.1 13V3M9 5.1 11.1 3l2.1 2.1"/>"#;
    FULL = r#"<path d="M2.9 6V3.6a.7.7 0 0 1 .7-.7H6M10 2.9h2.4a.7.7 0 0 1 .7.7V6M13.1 10v2.4a.7.7 0 0 1-.7.7H10M6 13.1H3.6a.7.7 0 0 1-.7-.7V10"/>"#;
    TAGS = r#"<path d="M2.7 7.6V3.4a.7.7 0 0 1 .7-.7h4.2l5.7 5.7-4.9 4.9z"/><path d="M5.6 5.6v.1"/>"#;
    MUSIC = r#"<path d="M6 11.6V3.9l6.6-1.3v7.7"/><circle cx="4.4" cy="11.6" r="1.6"/><circle cx="11" cy="10.3" r="1.6"/>"#;
    PREVIOUS = r#"<path fill="currentColor" d="M12 3.6v8.8L5.6 8z"/><path d="M4 3.6v8.8"/>"#;
    NEXT = r#"<path fill="currentColor" d="M4 3.6v8.8L10.4 8z"/><path d="M12 3.6v8.8"/>"#;
    VOLUME = r#"<path d="M2.6 6.2h2.2L8 3.6v8.8L4.8 9.8H2.6zM10.4 6a2.8 2.8 0 0 1 0 4M12 4.2a5.3 5.3 0 0 1 0 7.6"/>"#;
    MARK = r#"<path d="M4.4 2.8h7.2v10.4L8 10.4l-3.6 2.8z"/>"#;
    MARKED = r#"<path fill="currentColor" d="M4.4 2.8h7.2v10.4L8 10.4l-3.6 2.8z"/>"#;
    HEART = r#"<path d="M8 13 3.3 8.3a3 3 0 0 1 4.2-4.2l.5.5.5-.5a3 3 0 0 1 4.2 4.2z"/>"#;
    HEARTED = r#"<path fill="currentColor" d="M8 13 3.3 8.3a3 3 0 0 1 4.2-4.2l.5.5.5-.5a3 3 0 0 1 4.2 4.2z"/>"#;
    PENCIL = r#"<path d="m10.6 2.9 2.5 2.5-7.4 7.4-3.1.6.6-3.1zM9.1 4.4l2.5 2.5"/>"#;
    AUTO = r#"<path d="M4.4 3.6 8 7.2l3.6-3.6M4.4 8.8 8 12.4l3.6-3.6"/>"#;
    STATS = r#"<path d="M2.8 13.2h10.4M4.4 10.8V8M8 10.8V3.2M11.6 10.8V5.8"/>"#;
    PLUG = r#"<path d="M5.8 2.6V5M10.2 2.6V5M4 5.2h8v2.6a4 4 0 0 1-8 0zM8 11.9v1.6"/>"#;
}
