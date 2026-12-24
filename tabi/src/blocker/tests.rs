//! Tests of the blocker as a whole: each piece of the syntax with rules taken
//! from EasyList and EasyPrivacy, then the real lists themselves.

use super::*;
use alloc::format;
use alloc::string::ToString;
use alloc::vec;

fn blocker(list: &str) -> Blocker {
    let mut b = Blocker::new();
    b.add_list(list, ListKind::Ads);
    b
}

fn verdict(b: &Blocker, url: &str, page: &str, kind: Kind) -> Verdict {
    b.check(&Request { url, page_host: page, kind })
}

fn blocked(b: &Blocker, url: &str, page: &str, kind: Kind) -> bool {
    matches!(verdict(b, url, page, kind), Verdict::Block { .. })
}

#[test]
fn plain_substring_and_types() {
    let b = blocker("/banner/affiliate/*$image,subdocument\n");
    assert!(blocked(&b, "https://shop.com/banner/affiliate/1.png", "news.com", Kind::Image));
    assert!(blocked(&b, "https://shop.com/banner/affiliate/frame.html", "news.com", Kind::Subdocument));
    assert!(!blocked(&b, "https://shop.com/banner/affiliate/a.js", "news.com", Kind::Script));
    assert!(!blocked(&b, "https://shop.com/banner/affiliates/1.png", "news.com", Kind::Image));
    assert_eq!(
        verdict(&b, "https://shop.com/banner/affiliate/1.png", "news.com", Kind::Image),
        Verdict::Block { rule: "/banner/affiliate/*$image,subdocument".to_string() }
    );
}

#[test]
fn domain_anchor() {
    let b = blocker("||adnxs.com^\n");
    assert!(blocked(&b, "https://ib.adnxs.com/ut/v3/prebid", "example.com", Kind::Xhr));
    assert!(blocked(&b, "https://adnxs.com/x.js", "example.com", Kind::Script));
    assert!(blocked(&b, "HTTPS://IB.ADNXS.COM/x.js", "example.com", Kind::Script));
    assert!(!blocked(&b, "https://notadnxs.com/x.js", "example.com", Kind::Script));
    assert!(!blocked(&b, "https://adnxs.com.example.org/x.js", "example.com", Kind::Script));
    assert!(!blocked(&b, "https://example.com/?ref=adnxs.com/", "example.com", Kind::Script));
}

#[test]
fn wildcard_and_separator() {
    let b = blocker("||taboola.com^*/vignette-render.js\n");
    assert!(blocked(&b, "https://cdn.taboola.com/libtrc/x/vignette-render.js", "a.com", Kind::Script));
    assert!(!blocked(&b, "https://cdn.taboola.com/libtrc/x/render.js", "a.com", Kind::Script));
    let b = blocker("&adb=y&adb=y^$popup\n");
    assert!(blocked(&b, "https://x.com/?a=1&adb=y&adb=y", "a.com", Kind::Popup));
    assert!(blocked(&b, "https://x.com/?a=1&adb=y&adb=y&z", "a.com", Kind::Popup));
    assert!(!blocked(&b, "https://x.com/?a=1&adb=y&adb=yes", "a.com", Kind::Popup));
}

#[test]
fn start_and_end_anchors() {
    let b = blocker("|http*://*?$popup,third-party,domain=pornhub.com|redtube.com\n");
    assert!(blocked(&b, "https://ads.example.net/go?x=1", "www.pornhub.com", Kind::Popup));
    assert!(!blocked(&b, "https://ads.example.net/go", "www.pornhub.com", Kind::Popup));
    assert!(!blocked(&b, "https://ads.example.net/go?x=1", "example.com", Kind::Popup));
    let b = blocker("||tab.gladly.io/newtab/|$document,subdocument\n");
    assert!(blocked(&b, "https://tab.gladly.io/newtab/", "", Kind::Document));
    assert!(!blocked(&b, "https://tab.gladly.io/newtab/x", "", Kind::Document));
}

#[test]
fn third_party() {
    let b = blocker("||123date.me^$third-party\n/ajax/banners?page=$~third-party,xmlhttprequest\n");
    assert!(blocked(&b, "https://123date.me/a.js", "news.com", Kind::Script));
    assert!(!blocked(&b, "https://123date.me/a.js", "123date.me", Kind::Script));
    assert!(!blocked(&b, "https://cdn.123date.me/a.js", "www.123date.me", Kind::Script));
    assert!(blocked(&b, "https://www.site.co.uk/ajax/banners?page=1", "site.co.uk", Kind::Xhr));
    assert!(!blocked(&b, "https://www.site.co.uk/ajax/banners?page=1", "other.co.uk", Kind::Xhr));
}

#[test]
fn domain_option_and_negation() {
    let b = blocker(
        "||outbrain.com^$domain=bgr.com|buzzfeed.com|investing.com\n\
         ||bannersnack.com^$third-party,domain=~bannersnack.dev\n\
         /ad/images/*$image,domain=~studiocalling.it\n",
    );
    assert!(blocked(&b, "https://widgets.outbrain.com/outbrain.js", "www.buzzfeed.com", Kind::Script));
    assert!(!blocked(&b, "https://widgets.outbrain.com/outbrain.js", "example.com", Kind::Script));
    assert!(blocked(&b, "https://cdn.bannersnack.com/b/1.js", "example.com", Kind::Script));
    assert!(!blocked(&b, "https://cdn.bannersnack.com/b/1.js", "app.bannersnack.dev", Kind::Script));
    assert!(blocked(&b, "https://x.com/ad/images/1.png", "x.com", Kind::Image));
    assert!(!blocked(&b, "https://studiocalling.it/ad/images/1.png", "www.studiocalling.it", Kind::Image));
    // The most specific entry wins.
    let b = blocker("/promo/*$domain=a.com|~shop.a.com\n");
    assert!(blocked(&b, "https://a.com/promo/1", "news.a.com", Kind::Image));
    assert!(!blocked(&b, "https://a.com/promo/1", "shop.a.com", Kind::Image));
    // Entities.
    let b = blocker("/adx/*$domain=google.*\n");
    assert!(blocked(&b, "https://x.com/adx/1", "www.google.co.uk", Kind::Image));
    assert!(!blocked(&b, "https://x.com/adx/1", "google.example.com", Kind::Image));
}

#[test]
fn inverse_types() {
    let b = blocker("/adhandler/*$~subdocument\n");
    assert!(blocked(&b, "https://x.com/adhandler/1", "x.com", Kind::Image));
    assert!(!blocked(&b, "https://x.com/adhandler/1", "x.com", Kind::Subdocument));
    // No type: never the page itself, never a pop-up.
    assert!(!blocked(&b, "https://x.com/adhandler/1", "", Kind::Document));
    assert!(!blocked(&b, "https://x.com/adhandler/1", "x.com", Kind::Popup));
}

#[test]
fn pages_need_document() {
    let b = blocker("||adnxs.com^\n/r.php?u=https$document\n||doubleclick.net^$popup\n");
    assert!(!blocked(&b, "https://adnxs.com/", "", Kind::Document));
    assert!(blocked(&b, "https://go.example.com/r.php?u=https://shop.com/", "", Kind::Document));
    assert!(blocked(&b, "https://ad.doubleclick.net/x", "news.com", Kind::Popup));
    assert!(!blocked(&b, "https://ad.doubleclick.net/x", "news.com", Kind::Script));
    assert!(!blocked(&b, "https://ad.doubleclick.net/x", "", Kind::Document));
}

#[test]
fn exceptions() {
    let b = blocker("||tpc.googlesyndication.com^\n@@||tpc.googlesyndication.com^$domain=ads.google.com\n");
    assert!(blocked(&b, "https://tpc.googlesyndication.com/simgad/1", "news.com", Kind::Image));
    assert_eq!(
        verdict(&b, "https://tpc.googlesyndication.com/simgad/1", "ads.google.com", Kind::Image),
        Verdict::Exception
    );
    assert_eq!(verdict(&b, "https://example.com/", "example.com", Kind::Image), Verdict::Allow);
    // An exception for some types only.
    let b = blocker("||disqus.com^\n@@||disqus.com/embed/comments/$subdocument\n");
    assert_eq!(
        verdict(&b, "https://disqus.com/embed/comments/?f=x", "blog.com", Kind::Subdocument),
        Verdict::Exception
    );
    assert!(blocked(&b, "https://disqus.com/embed/comments/x.js", "blog.com", Kind::Script));
}

#[test]
fn important_beats_exceptions() {
    let mut b = Blocker::new();
    b.add_list("||clarity.ms/tag/$important,script,domain=phileweb.com\n", ListKind::Privacy);
    b.add_list("@@||clarity.ms^\n", ListKind::User);
    assert!(blocked(&b, "https://www.clarity.ms/tag/abc", "www.phileweb.com", Kind::Script));
    assert_eq!(verdict(&b, "https://www.clarity.ms/tag/abc", "news.com", Kind::Script), Verdict::Allow);
    // ... but not a page allowed with $document, nor an important exception.
    b.add_list("@@||phileweb.com^$document\n", ListKind::User);
    assert_eq!(verdict(&b, "https://www.clarity.ms/tag/abc", "www.phileweb.com", Kind::Script), Verdict::Exception);
    let mut b = Blocker::new();
    b.add_list("||clarity.ms/tag/$important,script\n@@||clarity.ms/tag/ok$important\n", ListKind::Privacy);
    assert!(blocked(&b, "https://www.clarity.ms/tag/abc", "a.com", Kind::Script));
    assert_eq!(verdict(&b, "https://www.clarity.ms/tag/ok", "a.com", Kind::Script), Verdict::Exception);
}

#[test]
fn document_exception_allows_the_whole_page() {
    let b = blocker("||adnxs.com^\n@@||optout.networkadvertising.org^$document\n");
    assert!(blocked(&b, "https://ib.adnxs.com/x.js", "news.com", Kind::Script));
    assert_eq!(
        verdict(&b, "https://ib.adnxs.com/x.js", "optout.networkadvertising.org", Kind::Script),
        Verdict::Exception
    );
}

#[test]
fn match_case() {
    let b = blocker("/BannerAd/$match-case\n/sponsor/\n");
    assert!(blocked(&b, "https://x.com/BannerAd/1.png", "x.com", Kind::Image));
    assert!(!blocked(&b, "https://x.com/bannerad/1.png", "x.com", Kind::Image));
    assert!(blocked(&b, "https://x.com/SPONSOR/1.png", "x.com", Kind::Image));
}

#[test]
fn regex_rules() {
    let b = blocker(
        "/^https?:\\/\\/(35|104)\\.(\\d){1,3}\\.(\\d){1,3}\\.(\\d){1,3}\\//$popup,third-party\n\
         /\\/[0-9a-f]{32}\\/invoke\\.js/$script,third-party\n\
         /(https?:\\/\\/)104\\.154\\..{100,}/\n",
    );
    assert!(blocked(&b, "http://104.21.3.4/landing", "site.com", Kind::Popup));
    assert!(!blocked(&b, "http://105.21.3.4/landing", "site.com", Kind::Popup));
    assert!(!blocked(&b, "http://104.21.3.4/landing", "site.com", Kind::Image));
    assert!(blocked(&b, "https://cdn.x.com/0123456789abcdef0123456789ABCDEF/invoke.js", "site.com", Kind::Script));
    assert!(!blocked(&b, "https://cdn.x.com/0123456789abcdef/invoke.js", "site.com", Kind::Script));
    let long = format!("https://104.154.1.1/{}", "a".repeat(120));
    assert!(blocked(&b, &long, "site.com", Kind::Image));
    assert!(!blocked(&b, "https://104.154.1.1/short", "site.com", Kind::Image));
}

#[test]
fn unsupported_rules_are_ignored() {
    let b = blocker(
        "||thegay.com^$csp=default-src 'self'\n\
         ||x.com/gtag/js$important,redirect=googletagmanager_gtm.js,script\n\
         /(?=x)ads/\n\
         example.com##+js(set, a, b)\n\
         rome2rio.com#?##hotel-list-wrapper li:has-text(Ad)\n\
         ! comment\n\
         [Adblock Plus 2.0]\n",
    );
    assert_eq!(b.rules(), 0);
    assert_eq!(b.ignored(), 5);
    assert!(!blocked(&b, "https://thegay.com/x.js", "a.com", Kind::Script));
    assert!(!blocked(&b, "https://x.com/gtag/js", "a.com", Kind::Script));
}

#[test]
fn badfilter_cancels_a_rule() {
    let b = blocker("||x.com^$third-party\n||y.com^\n||x.com^$third-party,badfilter\n");
    assert!(!blocked(&b, "https://x.com/a.js", "a.com", Kind::Script));
    assert!(blocked(&b, "https://y.com/a.js", "a.com", Kind::Script));
}

#[test]
fn non_web_addresses_are_allowed() {
    let b = blocker("ads\n");
    assert!(!blocked(&b, "data:image/png;base64,ads", "a.com", Kind::Image));
    assert!(!blocked(&b, "about:ads", "a.com", Kind::Document));
    assert!(blocked(&b, "https://x.com/ads", "a.com", Kind::Image));
}

#[test]
fn site_allowed_by_user() {
    let mut b = blocker("||adnxs.com^\n##.ADBAR\n");
    b.set_site_allowed("News.com", true);
    assert!(b.site_allowed("www.news.com"));
    assert_eq!(verdict(&b, "https://ib.adnxs.com/x.js", "www.news.com", Kind::Script), Verdict::Allow);
    assert!(b.hidden_selectors("www.news.com").is_empty());
    assert!(blocked(&b, "https://ib.adnxs.com/x.js", "other.com", Kind::Script));
    b.set_site_allowed("news.com", false);
    assert!(blocked(&b, "https://ib.adnxs.com/x.js", "www.news.com", Kind::Script));
    assert_eq!(b.hidden_selectors("www.news.com"), vec![".ADBAR"]);
}

#[test]
fn stats() {
    let mut b = Blocker::new();
    b.add_list("||adnxs.com^\n||doubleclick.net^$popup\n", ListKind::Ads);
    b.add_list("||scorecardresearch.com^$third-party\n", ListKind::Privacy);
    let mut s = PageStats::default();
    let mut check = |url: &str, kind: Kind| b.check_with_stats(&Request { url, page_host: "news.com", kind }, &mut s);
    check("https://ib.adnxs.com/x.js", Kind::Script);
    check("https://ib.adnxs.com/y.js", Kind::Script);
    check("https://sb.scorecardresearch.com/beacon.js", Kind::Script);
    check("https://ad.doubleclick.net/x", Kind::Popup);
    check("https://news.com/logo.png", Kind::Image);
    assert_eq!(s, PageStats { ads: 2, trackers: 1, popups: 1, hidden: 0 });
    assert_eq!(s.blocked(), 4);
    s.hidden += 3;
    s.reset();
    assert_eq!(s, PageStats::default());
}

#[test]
fn cosmetic_generic_specific_exceptions() {
    let b = blocker(
        "##.ADBAR\n\
         ###ad_banner\n\
         ##.adsbygoogle-noablate\n\
         reddit.com##shreddit-ad-post\n\
         extractpics.com,ifate.com#@#.adsbygoogle-noablate\n\
         example.com,~foo.example.com##.sponsor-box\n\
         google.*##.ad-row\n\
         blog.com#@#.ADBAR\n\
         #@#.ad-global-off\n\
         ##.ad-global-off\n",
    );
    let sel = |h: &str| {
        let mut v = b.hidden_selectors(h);
        v.sort();
        v
    };
    assert_eq!(sel("news.com"), ["#ad_banner", ".ADBAR", ".adsbygoogle-noablate"]);
    assert_eq!(sel("www.reddit.com"), ["#ad_banner", ".ADBAR", ".adsbygoogle-noablate", "shreddit-ad-post"]);
    assert_eq!(sel("www.ifate.com"), ["#ad_banner", ".ADBAR"]);
    assert_eq!(sel("example.com"), ["#ad_banner", ".ADBAR", ".adsbygoogle-noablate", ".sponsor-box"]);
    assert_eq!(sel("bar.foo.example.com"), ["#ad_banner", ".ADBAR", ".adsbygoogle-noablate"]);
    assert_eq!(sel("www.google.co.uk"), ["#ad_banner", ".ADBAR", ".ad-row", ".adsbygoogle-noablate"]);
    assert_eq!(sel("blog.com"), ["#ad_banner", ".adsbygoogle-noablate"]);
}

#[test]
fn cosmetic_page_exceptions() {
    let b = blocker(
        "##.ADBAR\n\
         wikipedia.org##.specific-ad\n\
         @@||wikipedia.org^$generichide\n\
         @@||quiet.com^$elemhide\n\
         @@||optout.networkadvertising.org^$document\n",
    );
    assert_eq!(b.hidden_selectors("en.wikipedia.org"), [".specific-ad"]);
    assert!(b.hidden_selectors("quiet.com").is_empty());
    assert!(b.hidden_selectors("optout.networkadvertising.org").is_empty());
    assert_eq!(b.hidden_selectors("other.org"), [".ADBAR"]);
}

#[test]
fn hostile_input_does_not_panic() {
    let mut b = Blocker::new();
    let junk = "@@\n||\n|\n$\n$$\n@@$\n##\n#@#\n/\n//\n///\n|||\n^\n*$domain=\n$domain=|\n\u{e9}\u{e9}##.x\n\
                /[/\n/(((((((((((((((((((((((((((((((((((((((a)))))))))))))))))))))))))))))))))))))))/\n\
                ||a.com^$domain=a.com|\n||b.com^$,\n";
    b.add_list(junk, ListKind::User);
    let long = format!("https://{}.com/{}", "a".repeat(3000), "%".repeat(5000));
    for url in ["", "https://", "https:///", "https://[::1", "https://a@/", long.as_str(), "https://\u{e9}.com/\u{e9}"]
    {
        for kind in [Kind::Document, Kind::Script, Kind::Popup] {
            let _ = b.check(&Request { url, page_host: "\u{e9}:80.", kind });
        }
    }
    let _ = b.hidden_selectors("");
    let _ = b.hidden_selectors("\u{e9}.");
}

// ---- The real lists ------------------------------------------------------

#[cfg(test)]
fn read_list(name: &str) -> std::string::String {
    let path = format!("{}/../root/arcane/system/blocker/{}", env!("CARGO_MANIFEST_DIR"), name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Every list tabi ships, as tabi loads them.
fn add_all(b: &mut Blocker) {
    for (name, kind) in [
        ("easylist.txt", ListKind::Ads),
        ("easyprivacy.txt", ListKind::Privacy),
        ("ublock-filters.txt", ListKind::Ads),
        ("ublock-badware.txt", ListKind::Ads),
        ("ublock-privacy.txt", ListKind::Privacy),
        ("ublock-quick-fixes.txt", ListKind::Ads),
        ("ublock-unbreak.txt", ListKind::Ads),
    ] {
        b.add_list(&read_list(name), kind);
    }
}

fn real() -> Blocker {
    let mut b = Blocker::new();
    add_all(&mut b);
    b
}

#[test]
fn real_lists() {
    let b = real();
    assert!(b.rules() > 100_000, "{} rules", b.rules());
    let check = |url: &str, page: &str, kind: Kind| b.check_detailed(&Request { url, page_host: page, kind });
    let block = |url: &str, page: &str, kind: Kind, cat: Category| {
        let (v, c) = check(url, page, kind);
        assert!(matches!(v, Verdict::Block { .. }), "{url} on {page} ({kind:?}): {v:?}");
        assert_eq!(c, Some(cat), "{url}: {v:?}");
    };
    let allow = |url: &str, page: &str, kind: Kind| {
        let (v, _) = check(url, page, kind);
        assert!(!matches!(v, Verdict::Block { .. }), "{url} on {page} ({kind:?}): {v:?}");
    };

    // Ads (EasyList).
    let adsense = "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js?client=ca-pub-1234";
    block(adsense, "example.com", Kind::Script, Category::Ad);
    block("https://ib.adnxs.com/ut/v3/prebid", "www.lemonde.fr", Kind::Xhr, Category::Ad);
    block("https://c.amazon-adsystem.com/aax2/apstag.js", "www.cnn.com", Kind::Script, Category::Ad);
    block("https://tpc.googlesyndication.com/simgad/123456", "www.bbc.co.uk", Kind::Image, Category::Ad);
    block("https://ad.doubleclick.net/ddm/clk/1;2", "news.com", Kind::Popup, Category::Popup);
    // In both lists (EasyPrivacy has `||outbrain.com^$third-party`).
    assert!(matches!(
        check("https://widgets.outbrain.com/outbrain.js", "www.buzzfeed.com", Kind::Script).0,
        Verdict::Block { .. }
    ));
    block("https://cdn.taboola.com/libtrc/site/vignette-render.js", "news.com", Kind::Script, Category::Ad);
    // Trackers (EasyPrivacy).
    block("https://www.google-analytics.com/analytics.js", "example.com", Kind::Script, Category::Tracker);
    block("https://www.googletagmanager.com/gtag/js?id=G-1", "example.com", Kind::Script, Category::Tracker);
    block("https://sb.scorecardresearch.com/beacon.js", "www.cnn.com", Kind::Script, Category::Tracker);
    block("https://static.hotjar.com/c/hotjar-1.js?sv=6", "shop.com", Kind::Script, Category::Tracker);
    block("https://pixel.quantserve.com/quant.js", "news.com", Kind::Script, Category::Tracker);
    block("https://static.criteo.net/js/ld/publishertag.js", "news.com", Kind::Script, Category::Tracker);
    block("https://en.wikipedia.org/beacon/event?x", "en.wikipedia.org", Kind::Image, Category::Tracker);

    for (url, page) in [
        ("https://securepubads.g.doubleclick.net/tag/js/gpt.js", "www.nytimes.com"),
        ("https://connect.facebook.net/en_US/fbevents.js", "shop.com"),
        ("https://bat.bing.com/bat.js", "shop.com"),
        ("https://js.adsrvr.org/up_loader.1.1.0.js", "shop.com"),
        ("https://cdn.segment.com/analytics.js/v1/x/analytics.min.js", "shop.com"),
        ("https://static.ads-twitter.com/uwt.js", "shop.com"),
        ("https://www.example.org/adserver.js", "www.example.org"),
    ] {
        assert!(matches!(check(url, page, Kind::Script).0, Verdict::Block { .. }), "{url}");
    }
    block("https://www.facebook.com/tr?id=1&ev=PageView", "shop.com", Kind::Image, Category::Tracker);
    block("https://img.example.org/b/ad728.png", "example.org", Kind::Image, Category::Ad);
    // `/adserver.$~stylesheet,~xmlhttprequest,domain=~konograma.com`
    allow("https://www.example.org/adserver.js", "www.konograma.com", Kind::Script);
    allow("https://www.example.org/adserver.css", "www.example.org", Kind::Stylesheet);

    // Pages and first-party content load.
    allow("https://en.wikipedia.org/wiki/Main_Page", "", Kind::Document);
    allow("https://upload.wikimedia.org/wikipedia/commons/a/a9/Example.png", "en.wikipedia.org", Kind::Image);
    allow("https://en.wikipedia.org/w/load.php?modules=startup&only=scripts", "en.wikipedia.org", Kind::Script);
    allow("https://html.duckduckgo.com/html/?q=jiro", "", Kind::Document);
    allow("https://duckduckgo.com/assets/logo_header.v109.svg", "html.duckduckgo.com", Kind::Image);
    allow("https://example.com/", "", Kind::Document);
    allow("https://www.iana.org/domains/example", "", Kind::Document);
    allow("https://github.com/rust-lang/rust", "", Kind::Document);
    allow("https://www.bbc.co.uk/news", "", Kind::Document);
    allow("https://news.ycombinator.com/item?id=1", "", Kind::Document);
    allow("https://fonts.googleapis.com/css2?family=Inter", "example.com", Kind::Stylesheet);
    allow("https://cdn.jsdelivr.net/npm/jquery@3/dist/jquery.min.js", "example.com", Kind::Script);
    for (url, page, kind) in [
        (
            "https://en.wikipedia.org/w/load.php?lang=en&modules=skins.vector.styles&only=styles",
            "en.wikipedia.org",
            Kind::Stylesheet,
        ),
        ("https://en.wikipedia.org/static/images/icons/wikipedia.png", "en.wikipedia.org", Kind::Image),
        (
            "https://upload.wikimedia.org/wikipedia/commons/thumb/1/1a/Ad_banner.jpg/220px-Ad_banner.jpg",
            "en.wikipedia.org",
            Kind::Image,
        ),
        ("https://en.wikipedia.org/wiki/Advertising", "", Kind::Document),
        ("https://html.duckduckgo.com/html/?q=ad+blocker", "", Kind::Document),
        ("https://external-content.duckduckgo.com/ip3/www.example.com.ico", "html.duckduckgo.com", Kind::Image),
        ("https://www.lemonde.fr/bucket/abc/js/main.js", "www.lemonde.fr", Kind::Script),
        ("https://github.githubassets.com/assets/app.js", "github.com", Kind::Script),
        ("https://avatars.githubusercontent.com/u/1?v=4", "github.com", Kind::Image),
        ("https://i.ytimg.com/vi/abc/hqdefault.jpg", "www.youtube.com", Kind::Image),
        ("https://ads.google.com/home/", "", Kind::Document),
        ("https://www.google.com/search?q=ads", "", Kind::Document),
        ("https://static.files.bbci.co.uk/core/website/assets/static/a.js", "www.bbc.co.uk", Kind::Script),
        ("https://ichef.bbci.co.uk/news/480/cpsprodpb/a.jpg", "www.bbc.co.uk", Kind::Image),
        ("https://www.google.com/recaptcha/api.js", "shop.com", Kind::Script),
        ("https://js.stripe.com/v3/", "shop.com", Kind::Script),
        ("https://ajax.googleapis.com/ajax/libs/jquery/3.7.1/jquery.min.js", "shop.com", Kind::Script),
        ("https://www.headlines.com/uploads/heading.png", "www.headlines.com", Kind::Image),
        ("https://www.loads.com/downloads/file.zip", "www.loads.com", Kind::Other),
    ] {
        allow(url, page, kind);
    }
    // A typed address of an ad server is not blocked without `$document`.
    allow("https://www.google-analytics.com/analytics.js", "", Kind::Document);
    // ads.google.com has its own exception for tpc.googlesyndication.com.
    allow("https://tpc.googlesyndication.com/simgad/1", "ads.google.com", Kind::Image);

    // Element hiding.
    let wiki = b.hidden_selectors("en.wikipedia.org");
    assert!(!wiki.iter().any(|s| s == "###ad_banner" || s == "#ad_banner"), "wikipedia has @@$generichide");
    let news = b.hidden_selectors("news.example.com");
    assert!(news.len() > 10_000, "{} generic selectors", news.len());
    assert!(news.iter().any(|s| s == "#ad_banner"));
    let reddit = b.hidden_selectors("www.reddit.com");
    assert!(reddit.iter().any(|s| s == "shreddit-ad-post"));
    assert!(!news.iter().any(|s| s == "shreddit-ad-post"));
    // No procedural or script rules leak out.
    for s in news.iter().chain(reddit.iter()) {
        assert!(!s.contains(":has-text(") && !s.starts_with('+') && !s.contains('{'), "{s}");
    }
}

// ---- Timing (run with `cargo test --release -- --ignored --nocapture`) ----

/// Addresses like those a browser requests: pages, their own resources, and
/// third-party ad, tracker and CDN requests, with varying paths.
fn sample_requests(n: usize) -> std::vec::Vec<(std::string::String, &'static str, Kind)> {
    let pages = [
        "en.wikipedia.org",
        "www.lemonde.fr",
        "www.bbc.co.uk",
        "news.ycombinator.com",
        "www.cnn.com",
        "github.com",
        "www.reddit.com",
        "html.duckduckgo.com",
        "stackoverflow.com",
        "www.amazon.de",
    ];
    let templates: &[(&str, Kind)] = &[
        ("https://{page}/wiki/Article_{n}", Kind::Document),
        ("https://{page}/static/css/main.{n}.css", Kind::Stylesheet),
        ("https://{page}/static/js/app.{n}.js", Kind::Script),
        ("https://{page}/images/photo-{n}.jpg?w=640&h=480", Kind::Image),
        ("https://upload.wikimedia.org/wikipedia/commons/thumb/a/a{n}/File_{n}.png/220px-File.png", Kind::Image),
        ("https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js?client=ca-pub-{n}", Kind::Script),
        ("https://www.google-analytics.com/g/collect?v=2&tid=G-{n}&cid=123.456", Kind::Xhr),
        ("https://www.googletagmanager.com/gtag/js?id=G-{n}", Kind::Script),
        ("https://securepubads.g.doubleclick.net/gampad/ads?iu=/{n}/home&sz=300x250", Kind::Xhr),
        ("https://cdn.jsdelivr.net/npm/lodash@4.17.{n}/lodash.min.js", Kind::Script),
        ("https://fonts.gstatic.com/s/inter/v{n}/font.woff2", Kind::Font),
        ("https://i.ytimg.com/vi/abc{n}/hqdefault.jpg", Kind::Image),
        ("https://connect.facebook.net/en_US/fbevents.js?v={n}", Kind::Script),
        ("https://cdn.taboola.com/libtrc/site{n}/loader.js", Kind::Script),
        ("https://api.{page}/v2/items?page={n}&sort=new", Kind::Xhr),
        ("https://{page}/assets/fonts/roboto-{n}.woff2", Kind::Font),
        ("https://ads.example-adserver.com/serve/banner_{n}.gif", Kind::Image),
        ("https://{page}/comments/{n}/load-more?after=t3_{n}", Kind::Xhr),
        ("https://static.xx.fbcdn.net/rsrc.php/v3/y{n}/r/abc.js", Kind::Script),
        ("https://www.youtube.com/embed/video{n}?autoplay=0", Kind::Subdocument),
    ];
    let mut out = std::vec::Vec::with_capacity(n);
    for i in 0..n {
        let page = pages[i % pages.len()];
        let (t, kind) = templates[(i / pages.len() + i) % templates.len()];
        let url = t.replace("{page}", page).replace("{n}", &(i * 7919 % 100_000).to_string());
        out.push((url, page, kind));
    }
    out
}

#[test]
#[ignore]
fn timing_load_memory_check() {
    let t = std::time::Instant::now();
    let mut b = Blocker::new();
    add_all(&mut b);
    let load = t.elapsed();
    let mem = b.memory();
    std::println!(
        "load: {:.1} ms, {} rules, {} ignored, memory {:.2} MiB",
        load.as_secs_f64() * 1e3,
        b.rules(),
        b.ignored(),
        mem as f64 / 1048576.0
    );
    std::println!(
        "  arena {:.2} MiB, rules {} ({:.2} MiB), block index {} tokens + {} untokenized, exceptions {} + {}, important {} + {}",
        b.arena.capacity() as f64 / 1048576.0,
        b.rules.len(),
        (b.rules.capacity() * core::mem::size_of::<Rule>()) as f64 / 1048576.0,
        b.block.map.len(),
        b.block.rest_len,
        b.exceptions.map.len(),
        b.exceptions.rest_len,
        b.important.map.len(),
        b.important.rest_len,
    );
    let reqs = sample_requests(100_000);
    let t = std::time::Instant::now();
    let mut blocked = 0;
    for (url, page, kind) in &reqs {
        let page_host = if *kind == Kind::Document { "" } else { page };
        if matches!(b.check(&Request { url, page_host, kind: *kind }), Verdict::Block { .. }) {
            blocked += 1;
        }
    }
    let check = t.elapsed();
    let per = check.as_secs_f64() * 1e6 / reqs.len() as f64;
    std::println!("check: {:.2} us average over {} requests ({} blocked)", per, reqs.len(), blocked);
    let t = std::time::Instant::now();
    let mut n = 0;
    for _ in 0..100 {
        n += b.hidden_selectors("news.example.com").len();
    }
    std::println!("hidden_selectors: {:.0} us per page ({} selectors)", t.elapsed().as_secs_f64() * 1e4, n / 100);
    if !cfg!(debug_assertions) {
        assert!(load.as_secs_f64() < 1.5, "load {load:?}");
        assert!(mem < 20 << 20, "memory {mem}");
        assert!(per < 20.0, "check {per} us");
    }
}

#[test]
fn ublock_if_blocks_are_read_for_no_build() {
    let list = "||always.test^\n\
                !#if env_firefox\n||firefox-only.test^\n!#else\n||not-firefox.test^\n!#endif\n\
                !#if !env_mobile\n||desktop.test^\n!#if cap_html_filtering\n||html.test^\n!#endif\n!#endif\n\
                !#if env_chromium || !ext_ubol\n||either.test^\n!#endif\n\
                !#if env_safari && !env_mobile\n||both.test^\n!#endif\n\
                !#include filters-2026.txt\n||after.test^";
    let b = blocker(list);
    let on = |h: &str| blocked(&b, &format!("https://{h}/x.js"), "page.test", Kind::Script);
    assert!(on("always.test") && on("not-firefox.test") && on("desktop.test") && on("either.test") && on("after.test"));
    assert!(!on("firefox-only.test") && !on("html.test") && !on("both.test"));
}

#[test]
#[ignore]
fn timing_slowest_regexes() {
    let b = real();
    let reqs = sample_requests(2000);
    let mut times: std::vec::Vec<(f64, usize)> = std::vec::Vec::new();
    for (i, re) in b.regexes.iter().enumerate() {
        let t = std::time::Instant::now();
        for (url, _, _) in &reqs {
            let lower = url.to_ascii_lowercase();
            core::hint::black_box(re.is_match(if re.icase() { lower.as_bytes() } else { url.as_bytes() }));
        }
        times.push((t.elapsed().as_secs_f64() * 1e6 / reqs.len() as f64, i));
    }
    times.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    let total: f64 = times.iter().map(|t| t.0).sum();
    std::println!("all regexes: {total:.2} us per URL");
    for (us, i) in times.iter().take(15) {
        let r = b.rules.iter().find(|r| r.flags & F_REGEX != 0 && r.pat_len as usize == *i).unwrap();
        std::println!("{us:.3} us  {}", b.text(r));
    }
}

#[test]
#[ignore]
fn timing_hiding_on_a_big_flat_page() {
    let b = real();
    let hidden: std::vec::Vec<crate::css::Selector> = b
        .hidden_selectors("news.example.com")
        .iter()
        .flat_map(|s| crate::css::parse_selector_list(s).unwrap_or_default())
        .collect();
    for kib in [400usize, 1000] {
        let dom = crate::html::parse_str(&"<p>a paragraph</p>".repeat(kib * 1024 / 18));
        let t = std::time::Instant::now();
        crate::css::compute(&dom, &[], &hidden);
        let s = t.elapsed().as_secs_f64();
        std::println!("{kib} KiB of <p>, {} hiding selectors: {s:.2} s", hidden.len());
        assert!(s < 3.0);
    }
}
