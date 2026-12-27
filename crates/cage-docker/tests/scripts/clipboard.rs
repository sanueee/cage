//! `xclip` and `wl-paste` hand out images and nothing else.

use std::process::Output;

use crate::{Image, Server, run, stderr};

fn image(port: u16) -> Image {
    let image = Image::new(|_| ());
    for name in ["xclip", "wl-paste"] {
        let text = std::fs::read_to_string(image.path(&format!("wrappers/{name}"))).unwrap();
        image.script(&format!("wrappers/{name}"), &text.replace("gate:18081", &format!("127.0.0.1:{port}")));
    }
    image
}

/// The proxy leads nowhere: the clipboard has to be reached without it.
fn call(image: &Image, line: &str) -> Output {
    let mut words = line.split(' ');
    let mut cmd = image.command(words.next().unwrap());
    for name in ["HTTP_PROXY", "http_proxy", "ALL_PROXY"] {
        cmd.env(name, "http://127.0.0.1:1");
    }
    run(cmd.args(words))
}

#[test]
fn images_arrive_byte_for_byte() {
    let png: Vec<u8> =
        b"\x89PNG\r\n\x1a\n".iter().copied().chain((0..=255).cycle().take(100_000)).chain([10, 10]).collect();
    let server = Server::ok(&png);
    let image = image(server.port);
    for line in [
        "xclip -selection clipboard -t image/png -o",
        "xclip -sel c -o -target image/png",
        "wl-paste --type image/png",
        "wl-paste -t image/png",
        "wl-paste --no-newline --type=image/png",
        "wl-paste -t image",
    ] {
        let out = call(&image, line);
        assert!(out.status.success() && out.stdout == png, "{line}: {} bytes, {}", out.stdout.len(), stderr(&out));
    }
    assert!(server.requests().iter().all(|r| r == "GET /png HTTP/1.1"));
}

#[test]
fn types_are_listed() {
    let server = Server::ok("image/png\n");
    let image = image(server.port);
    for line in ["xclip -selection clipboard -t TARGETS -o", "wl-paste --list-types", "wl-paste -l"] {
        assert_eq!(call(&image, line).stdout, b"image/png\n", "{line}");
    }
    assert!(server.requests().iter().all(|r| r == "GET /targets HTTP/1.1"));
}

#[test]
fn an_empty_clipboard_and_a_closed_bridge_are_errors() {
    let empty = Server::new("HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\n\r\nnone");
    for port in [empty.port, 1] {
        for line in ["xclip -selection clipboard -t image/png -o", "wl-paste -l"] {
            let out = call(&image(port), line);
            assert_eq!((out.status.code(), &out.stdout[..]), (Some(1), &b""[..]), "{line}");
            assert_eq!(stderr(&out).lines().count(), 1);
        }
    }
}

#[test]
fn text_and_writing_are_refused_without_a_request() {
    let server = Server::ok("secret");
    let image = image(server.port);
    for line in [
        "xclip",
        "xclip -selection clipboard",
        "xclip -selection clipboard -o",
        "xclip -selection clipboard -t text/plain -o",
        "xclip -selection clipboard -t image/png -i",
        "xclip -selection clipboard -t image/png",
        "xclip -selection primary -t image/png -o",
        "xclip -t image/png -o",
        "xclip -selection",
        "wl-paste",
        "wl-paste -n",
        "wl-paste --type text/plain",
        "wl-paste --type",
        "wl-paste --watch cat",
    ] {
        let out = call(&image, line);
        assert_eq!((out.status.code(), &out.stdout[..]), (Some(1), &b""[..]), "{line}");
        assert_eq!(stderr(&out).lines().count(), 1, "{line}");
    }
    assert!(server.requests().is_empty());
}
