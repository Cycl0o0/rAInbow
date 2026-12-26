//! The page, sent whole: markup, styles and script in one answer.
use rainbow_types::VERSION;

use crate::Options;

const HTML: &str = include_str!("ui/index.html");
const CSS: &str = include_str!("ui/style.css");
/// One script, in one scope of its own, from the files it is written in.
const JS: &str = concat!(
    "(() => {\n\"use strict\";\n",
    include_str!("ui/core.js"),
    include_str!("ui/room.js"),
    include_str!("ui/pages.js"),
    include_str!("ui/main.js"),
    "})();\n",
);

/// Only what this answer carries may run or load. Nothing is fetched from elsewhere.
pub fn policy(nonce: &str) -> String {
    format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'nonce-{nonce}'; \
         connect-src 'self'; img-src data:; base-uri 'none'; form-action 'none'; \
         frame-ancestors 'none'"
    )
}

fn flag(on: bool) -> &'static str {
    if on { "yes" } else { "no" }
}

pub fn render(nonce: &str, options: &Options) -> String {
    // The settings and the nonce go in first: the styles and the script are pasted in
    // last and never searched, so nothing in them can be mistaken for a placeholder.
    HTML.replace("{{nonce}}", nonce)
        .replace("{{version}}", VERSION)
        .replace("{{control}}", flag(options.control))
        .replace("{{full}}", flag(options.allow_full))
        .replacen("/*STYLES*/", CSS, 1)
        .replacen("/*SCRIPT*/", JS, 1)
}

/// What a browser gets without the token. A tab that had it finds its way back in;
/// anyone else is told where the address comes from.
pub fn locked(nonce: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>rAInbow</title>\
         <style nonce=\"{nonce}\">body{{font:15px/1.5 system-ui,sans-serif;max-width:34rem;\
         margin:18vh auto;padding:0 1.5rem;color:#1c1b19;background:#f6f4ee}}\
         code{{font-family:ui-monospace,Menlo,Consolas,monospace}}\
         @media (prefers-color-scheme:dark){{body{{color:#e8e6df;background:#16181b}}}}</style>\
         </head><body><h1>rAInbow</h1>\
         <p>This dashboard opens with its access token. Use the address that \
         <code>rainbow web</code> printed in the terminal.</p>\
         <script nonce=\"{nonce}\">try{{const t=sessionStorage.getItem(\"rainbow-token\");\
         if(t&&!location.search){{sessionStorage.removeItem(\"rainbow-token\");\
         location.replace(\"/?token=\"+encodeURIComponent(t))}}}}catch(e){{}}</script>\
         </body></html>\n"
    )
}
