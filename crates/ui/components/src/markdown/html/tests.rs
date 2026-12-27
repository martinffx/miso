//! Codex's `clipboard_html_tests.rs` at commit 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`).
//! Modified for Miso: a link that is not to the web is its label alone.

use super::render_html;

#[test]
fn rich_formatting_is_kept() {
    let markdown = "# Findings\n\nRead [the source](https://example.com/source?q=1&v=2).\n\n\
        - **Bold**, *italic*, ~~removed~~, and `inline <code>`\n\n> A quoted finding.\n\n\
        ```rust\nfn main() { println!(\"<hello>\"); }\n```\n\n\
        | Item | Result |\n| --- | --- |\n| Copy | Formatted |\n";

    assert_eq!(
        render_html(markdown),
        "<h1>Findings</h1>\n\
         <p>Read <a href=\"https://example.com/source?q=1&amp;v=2\">the source</a>.</p>\n\
         <ul>\n<li><strong>Bold</strong>, <em>italic</em>, <del>removed</del>, and <code>inline &lt;code&gt;</code></li>\n</ul>\n\
         <blockquote>\n<p>A quoted finding.</p>\n</blockquote>\n\
         <pre><code class=\"language-rust\">fn main() { println!(\"&lt;hello&gt;\"); }\n</code></pre>\n\
         <table><thead><tr><th>Item</th><th>Result</th></tr></thead><tbody>\n\
         <tr><td>Copy</td><td>Formatted</td></tr>\n</tbody></table>\n"
    );
}

#[test]
fn images_are_their_alt_text() {
    assert_eq!(
        render_html(
            "![tracking pixel](https://example.com/pixel)\n\n\
             [![**Preview** & details](https://example.com/image.png)](https://example.com/page)"
        ),
        "<p>tracking pixel</p>\n\
         <p><a href=\"https://example.com/page\"><strong>Preview</strong> &amp; details</a></p>\n"
    );
}

#[test]
fn raw_html_is_escaped() {
    assert_eq!(
        render_html("<script>alert(1)</script>\n\nHello <img src=x onerror=alert(1)>!"),
        "&lt;script&gt;alert(1)&lt;/script&gt;\n<p>Hello &lt;img src=x onerror=alert(1)&gt;!</p>\n"
    );
}

#[test]
fn only_web_links_are_links() {
    for destination in [
        "javascript:alert(1)",
        "JaVaScRiPt:alert(1)",
        "jav&#x61;script:alert(1)",
        "data:text/html,unsafe",
        "file:///etc/passwd",
        "/repo/file.rs",
        "http:///no-host",
        "https:relative",
    ] {
        assert_eq!(
            render_html(&format!("[link]({destination}) ![image]({destination})")),
            "<p>link image</p>\n",
            "{destination}"
        );
    }
    assert_eq!(render_html("<a@example.com>"), "<p>a@example.com</p>\n");
    assert_eq!(
        render_html("[a](HTTP://example.com)"),
        "<p><a href=\"HTTP://example.com\">a</a></p>\n"
    );
}

#[test]
fn nothing_escapes_an_attribute() {
    let html = render_html(
        "[a](<https://e.com/\"onmouseover=\"x> \"t\\\" onclick=\\\"y\")\n\n```\"><script>\nx\n```",
    );

    assert!(!html.contains("<script"), "{html}");
    assert!(!html.contains("\"onmouseover"), "{html}");
    assert!(!html.contains("title="), "{html}");
}
