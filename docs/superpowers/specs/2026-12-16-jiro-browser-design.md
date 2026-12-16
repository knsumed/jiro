# tabi — the jiro web browser (design, draft)

Date: 2026-12-16. Status: proposal, nothing built. Mockups: `docs/mockups/browser.html` (`browser.png`: start page; `browser-results.png`: open `browser.html#results`).

Asked for: a web browser that searches with DuckDuckGo or with jiro's own search, has an ad blocker built in, and looks like the jiro desktop.

## Name

**tabi** (Japanese for "journey"). Short, two syllables ending in *i* like kiro and jiro, easy to say in English and French. The menu shows `tabi — web browser`, the same way it shows `jyu — jsh sessions`.

Alternatives: **jweb** (follows jsh / jfs), **roam** (plain English verb), **look**. No trademark search has been done for any of them.

## What it needs from jiro, in order

1. **M10 graphics and mouse** (already planned): framebuffer, drawing API, windows.
2. **Fonts.** The 8x16 jyu font is enough for the window frame. Pages need proportional text in several sizes: a small TrueType rasteriser and fonts whose licence allows bundling (each font's licence to be checked before shipping).
3. **PCI** (roadmap "later"), then a **network card driver**: virtio-net first (what QEMU offers), e1000 / Intel 8254x second (also in QEMU, and in older real PCs).
4. **Network stack**, as an M8-style service in user space: Ethernet, ARP, IPv4, DHCP, UDP, DNS, TCP. IPv6 later. jsh gets a small `get <url>` command to test it.
5. **A wall clock and random numbers**: TLS checks certificate dates and needs good randomness (CMOS clock; RDRAND/RDSEED or virtio-rng).
6. **TLS**, then **HTTP/1.1** (with chunked replies and gzip, so also *inflate*), then image decoders (PNG first: inflate again; GIF, JPEG later).
7. **The language.** jiro-lang today has `int`, `bool`, `text`, `bytes`, no structs and no floats. A browser needs both. Either jl grows them first, or tabi is a Rust user program, which needs a Rust-to-`.jx` path that does not exist yet. Open.

## Engine: write our own, or port one

**A. Our own small engine (recommended for tabi).** No JavaScript at first. Realistic first subset:
- HTML: a forgiving tokenizer and tree builder after the WHATWG algorithm, without the rarest error cases; `<a>`, headings, lists, `<img>`, `<pre>`, simple tables, forms with text fields and buttons (GET and POST).
- CSS: type / class / id / descendant / child selectors, specificity and the cascade, `display` (block, inline, inline-block, none), the box model, colours, font size and weight, `width` / `max-width`, text alignment. Flexbox next; grid, animations and transforms much later.
- Layout: block and inline flow, line breaking, floats later.

This is enough for DuckDuckGo's no-JavaScript pages, Wikipedia, documentation sites and blogs. It is not enough for web apps (mail, maps, video sites). A JavaScript engine is a project the size of the rest of tabi put together; not before tabi 2.

Prior art to read, not copy: Dillo, NetSurf (GPL-2.0 [7], so no code reuse in an MIT project), litehtml (BSD-3-Clause, layout only, it draws nothing itself [8]).

**B. Port an existing engine later.** Ladybird is BSD-2-Clause [9] (licence fine) but is large C++ written for POSIX-like systems (our reading) and calls itself "alpha software" [9]. Servo is MPL-2.0 [10] (file-level copyleft: fine next to MIT code, changed Servo files stay MPL) and is Rust; we expect it to need threads, a GPU path and much of `std` (not checked in detail).

**C. Run Firefox or Chromium through the Linux compatibility layer** (Flatpak), once it exists. This is the only honest route to the whole modern web. It would be a separate program, not tabi; tabi can offer "open this page in Firefox".

Decision: A for tabi; C for heavy sites much later; B only if jiro grows POSIX-like enough, which the anti-goals argue against.

## TLS: write our own, or port

Writing our own TLS for real use is not recommended: TLS 1.3 needs X25519, AES-GCM or ChaCha20-Poly1305, SHA-2, HKDF, RSA and ECDSA checks, X.509 parsing, all in constant time. Good to learn from, dangerous to trust. Permissive choices:

| Library | Licence | Notes |
|---|---|---|
| BearSSL | MIT [3] | C, small, no dynamic memory. TLS 1.0-1.2 only (1.3 "not yet implemented"), "beta-quality", version 0.6 [3]. |
| rustls | Apache-2.0 / MIT / ISC, your choice [4] | TLS 1.2 and 1.3. Needs a crypto provider since 0.24 [4]; its buffered `Connection` API needs the `std` feature [11]. |
| ring (provider) | Apache-2.0 and ISC [12] | Most C and assembly from BoringSSL [12]. |
| rustls-rustcrypto | Apache-2.0 / MIT [13] | Pure Rust, but says "DO NOT USE IN PRODUCTION" and needs `std` today [13]. |
| webpki-roots (root certificates) | data CDLA-Permissive-2.0, code MIT/Apache [14] | Mozilla's trusted roots, from the CCADB [14]. |

Plan: port **BearSSL** first (same licence as jiro, freestanding C, works with a tiny libc) to reach TLS 1.2 sites; move to **rustls** for TLS 1.3 if tabi is in Rust. Ship root certificates from webpki-roots with its licence notice.

## Search

**DuckDuckGo.** tabi sends the query as an ordinary page load and shows DuckDuckGo's own page, as any browser does. DuckDuckGo lists two no-JavaScript versions, `duckduckgo.com/html` and `duckduckgo.com/lite`, which "come up automatically for some browsers that don't work with the regular JavaScript version" and "lack some of the features" of the main site [5]. tabi starts with the HTML one.

What the terms say: the Terms of Service (last updated 7 January 2025) say "You must comply with the DuckDuckGo Acceptable Use Policy" and give no rights to DuckDuckGo's trademarks [1]. The Acceptable Use Policy forbids, among others: "Frame, inline link, or similarly display any portion of the services within another service", "Sell or resell any portion of the services", and "Interfere with or disrupt the integrity or performance of the services" [2]. Neither page mentions scraping, bots or an API by name. So: tabi never fetches DuckDuckGo results in the background, never re-draws them inside jiro search, and names DuckDuckGo in plain text only, with no logo. If jiro ever ships DuckDuckGo as the default engine in a release, ask DuckDuckGo first.

**jiro search**, realistically, in three steps:
1. **Local**: the jiro manual, your files, your bookmarks and history. Offline, easy.
2. **A small hand-picked index**: a host tool crawls a short list of sites (obeying `robots.txt`), builds an inverted index, and a small server answers queries. Limits: someone must run and pay for the server; coverage stays small; pages go stale; it will never compete with a general engine. The mockup says so in plain words ("small on purpose; for anything else, use DuckDuckGo").
3. **Optional outside index** such as Marginalia Search's API: a shared `public` key that often hits its rate limit (HTTP 503), free non-commercial keys on request by e-mail, results under CC BY-NC-SA 4.0, paid commercial keys [6]. Shipping one shared key inside an open-source OS is a poor fit; leave it as a setting the user fills in.

Not an option: a "meta-search" that pulls DuckDuckGo results into jiro search (see [2]).

## Ad blocker

Filter lists and their licences:
- **EasyList** (EasyPrivacy comes from the same project; check its file header before shipping): "dual licensed under the GNU General Public License version 3 ... or (at your option) any later version" and "Creative Commons Attribution-ShareAlike 3.0 Unported, or (at your option) any later version", "unless otherwise noted" [15].
- uBlock Origin's lists (uAssets): GPL-3.0 [16].
- Peter Lowe's list: no formal licence; only "Feel free to combine this list with yours or lists from other sites and put it up on the web" [17]. Do not bundle without asking the author.
- StevenBlack hosts: the repository is MIT, but its sources carry their own terms, some non-commercial (CC BY-NC-SA 4.0, "non-commercial with attribution") [18].

What this means for an MIT OS (not legal advice): the list is data, shipped as its own file under its own licence; tabi's code stays MIT. It cannot be relabelled MIT. Ship `/jiro/system/blocker/easylist.txt` next to its licence text and a pointer to its source, the same way the roadmap treats GPL programs. Simpler still: ship no list and ask on first start, in plain words: "Get the blocker rules from easylist.to now?".

Filter syntax, first subset (from Adblock Plus's "How to write filters" [19]):
- `!` comments, `[Adblock Plus 2.0]` header (ignored);
- address rules with `||` (domain anchor), `|` (start or end), `*`, `^`;
- `@@` exceptions;
- options `$third-party`, `$domain=`, and the types `script`, `image`, `stylesheet`, `subdocument`, `popup`;
- element hiding `##selector` and `example.com##selector` with the simple selectors tabi's CSS already knows; `#@#` exceptions.

Later or never: regular-expression rules, `#?#` extended selectors, `$csp`, `$rewrite`, `$header`, uBlock scriptlets. Rules are indexed by domain and by token so a page check stays fast. With no JavaScript in tabi 1, most trackers do nothing anyway; blocking still saves downloads and hides ad boxes.

The shield in the tool row shows the count for the current page; its pop-up shows today's totals, an on/off switch per site and "see what was blocked".

## Size and place in the roadmap

Rough guesses, not measured: PCI and virtio-net 2-3k lines; e1000 1-2k; network stack 6-12k; TLS port glue 1-2k (BearSSL itself stays a separate, unmodified library); HTTP, inflate, PNG 4-7k; font rasteriser 2-5k; HTML 3-6k; CSS 4-8k; layout and paint 8-15k; window, tabs, address row 3-5k; blocker 1-2k; local jiro search 1-2k; crawler and indexer (host tools) 2-4k. About **40 000-70 000 lines** for a browser without JavaScript.

Proposed order after M10:
- **M11 network**: PCI, virtio-net, IP/UDP/TCP/DNS service, `get` in jsh.
- **M12 secure web**: clock, random numbers, BearSSL, HTTP/1.1, inflate.
- **M13 tabi 1**: HTML/CSS subset, tabs, DuckDuckGo HTML page, blocker, local jiro search.
- **M14 jiro search 2**: the hand-picked index and its server.
- Much later: JavaScript, or Firefox through the Linux compatibility layer.

Open: tabi's language (jl or Rust), who hosts jiro search, a name check for "tabi".

## Sources (checked 2026-12-16)

1. DuckDuckGo Terms of Service — https://duckduckgo.com/terms
2. DuckDuckGo Acceptable Use Policy — https://duckduckgo.com/acceptable-use
3. BearSSL — https://bearssl.org/
4. rustls — https://github.com/rustls/rustls
5. DuckDuckGo help, non-JavaScript — https://duckduckgo.com/duckduckgo-help-pages/features/non-javascript
6. Marginalia Search API — https://about.marginalia-search.com/article/api
7. NetSurf licence — https://www.netsurf-browser.org/about/licence/
8. litehtml — https://github.com/litehtml/litehtml
9. Ladybird — https://github.com/LadybirdBrowser/ladybird
10. Servo — https://github.com/servo/servo
11. rustls docs (0.23.49) — https://docs.rs/rustls/latest/rustls/
12. ring — https://github.com/briansmith/ring
13. rustls-rustcrypto — https://github.com/RustCrypto/rustls-rustcrypto
14. webpki-roots — https://github.com/rustls/webpki-roots
15. EasyList licence — https://easylist.to/pages/licence.html
16. uBlock Origin uAssets — https://github.com/uBlockOrigin/uAssets
17. Peter Lowe's list — https://pgl.yoyo.org/adservers/
18. StevenBlack hosts — https://github.com/StevenBlack/hosts
19. Adblock Plus, How to write filters — https://help.adblockplus.org/hc/en-us/articles/360062733293-How-to-write-filters
