//! tabi's user-agent style sheet: what every page starts from, written
//! for tabi after the "Rendering" section of the HTML standard.

/// The user-agent style sheet. [`super::compute`] always applies it
/// first (as the user-agent origin); callers pass only page sheets.
pub const UA_SHEET: &str = r#"
html, body, address, blockquote, center, dialog, div, figure, figcaption, footer, form, header, hr, legend,
listing, main, p, plaintext, pre, search, xmp, article, aside, h1, h2, h3, h4, h5, h6, hgroup, nav, section,
dl, dd, dt, ol, ul, menu, dir, details, summary, fieldset, optgroup, caption, frameset, frame, noframes,
address { display: block }

head, script, style, template, title, meta, link, base, datalist, area, param, source, track, rp, noembed,
[hidden], input[type=hidden i], col, colgroup { display: none }

dialog:not([open]) { display: none }
details:not([open]) > :not(summary) { display: none }

html { color: #000; background-color: #fff }
body { margin: 8px }

p, blockquote, figure, dl, listing, xmp, pre, plaintext, menu, dir, ul, ol { margin-top: 1em; margin-bottom: 1em }
blockquote, figure { margin-left: 40px; margin-right: 40px }
dd { margin-left: 40px }
ul ul, ul ol, ol ul, ol ol, ul menu, menu ul, ol menu, menu ol, menu menu { margin-top: 0; margin-bottom: 0 }

h1 { font-size: 2em; margin-top: .67em; margin-bottom: .67em }
h2 { font-size: 1.5em; margin-top: .83em; margin-bottom: .83em }
h3 { font-size: 1.17em; margin-top: 1em; margin-bottom: 1em }
h4 { font-size: 1em; margin-top: 1.33em; margin-bottom: 1.33em }
h5 { font-size: .83em; margin-top: 1.67em; margin-bottom: 1.67em }
h6 { font-size: .67em; margin-top: 2.33em; margin-bottom: 2.33em }
h1, h2, h3, h4, h5, h6, b, strong, th, dt, legend, optgroup { font-weight: bold }
article h1, aside h1, nav h1, section h1 { font-size: 1.5em; margin-top: .83em; margin-bottom: .83em }

ul, ol, menu, dir { padding-left: 40px }
ul, menu, dir { list-style-type: disc }
ol { list-style-type: decimal }
ul ul, ol ul, menu ul, ul menu { list-style-type: circle }
ul ul ul, ul ol ul, ol ul ul, ol ol ul { list-style-type: square }
li { display: list-item }
summary { display: list-item; list-style-type: disc }

i, cite, em, var, dfn, address { font-style: italic }
u, ins { text-decoration: underline }
s, strike, del { text-decoration: line-through }
small, sub, sup { font-size: smaller }
big { font-size: larger }
mark { background-color: yellow; color: black }
center { text-align: center }
pre, listing, xmp, plaintext { white-space: pre }
textarea { white-space: pre-wrap }
nobr { white-space: nowrap }

a:any-link { color: #0000ee; text-decoration: underline }

hr { margin: .5em auto; border-style: inset; border-width: 1px; color: gray; border-color: gray }

table { display: table }
tr { display: table-row }
td, th { display: table-cell; padding: 1px }
thead, tbody, tfoot { display: table-row-group }
caption { text-align: center }
th { text-align: center }

input, button, select, textarea, meter, progress { display: inline-block; border: 1px solid #767676; background-color: #fff }
input, textarea, select { padding: 1px 2px }
button, input[type=submit i], input[type=button i], input[type=reset i] { padding: 1px 6px; background-color: #efefef }
input[type=checkbox i], input[type=radio i] { padding: 0 }
img, iframe, embed, object, video, canvas, svg { display: inline-block }

fieldset { margin-left: 2px; margin-right: 2px; padding: .35em .75em .625em; border: 2px groove #c0c0c0 }
legend { padding-left: 2px; padding-right: 2px }
"#;
