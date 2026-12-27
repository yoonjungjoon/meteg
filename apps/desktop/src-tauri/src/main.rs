//! There is no WebView command bridge. The launcher obtains one URL from
//! the private user socket, then all work uses the ordinary web client.
use std::{env, io, process::Command};
use tauri::{
    AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder,
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
    webview::NewWindowResponse,
};

fn launch_url(text: &str) -> io::Result<Url> {
    let invalid = || io::Error::other("invalid daemon launch address");
    let url = Url::parse(text.trim()).map_err(|_| invalid())?;
    if url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || !matches!(url.port(), Some(1..))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || !url
            .fragment()
            .and_then(|s| s.strip_prefix("code="))
            .is_some_and(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(invalid());
    }
    Ok(url)
}

fn open(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(window) = app.get_webview_window("main") {
        window.show()?;
        window.unminimize()?;
        window.set_focus()?;
        return Ok(());
    }
    let launcher = env::var_os("METEG_CLI").unwrap_or_else(|| "meteg".into());
    let mut command = Command::new(launcher);
    command.args(["open", "--print-url"]);
    if let Some(dir) = env::var_os("METEG_STATE_DIR") {
        command.arg("--state-dir").arg(dir);
    }
    let output = command.output()?;
    if !output.status.success() {
        return Err(io::Error::other("meteg open failed").into());
    }
    let url = launch_url(std::str::from_utf8(&output.stdout)?)?;
    let origin = url.origin();
    WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
        .title("Meteg")
        .inner_size(1440., 900.)
        .min_inner_size(380., 540.)
        .on_navigation(move |dest| dest.origin() == origin)
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_download(|_, _| false)
        .disable_drag_drop_handler()
        .build()?;
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let show = MenuItem::with_id(app, "show", "Meteg 열기", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "데스크톱 종료", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &quit])?;
            TrayIconBuilder::new()
                .icon(app.default_window_icon().expect("app icon").clone())
                .menu(&menu)
                .tooltip("Meteg")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Err(e) = open(app) {
                            eprintln!("Cannot open Meteg: {e}");
                        }
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;
            open(app.handle())
        })
        .build(tauri::generate_context!())
        .expect("cannot start Meteg")
        .run(|_, event| {
            // Closing a view must release its network connection. Reopening from
            // the tray asks for a new ticket and starts from a fresh snapshot.
            if let tauri::RunEvent::ExitRequested {
                code: None, api, ..
            } = event
            {
                api.prevent_exit();
            }
        });
}

#[test]
fn only_daemon_bootstrap_urls_are_accepted() {
    let url = "http://127.0.0.1:34567/#code=0123456789abcdef0123456789abcdef";
    assert!(launch_url(url).is_ok());
    for bad in [
        url.replace("127.0.0.1", "localhost"),
        url.replace("http:", "https:"),
        url.replace("34567", "0"),
        url.replace("#", "?"),
        url.replace("/#", "/other#"),
        url.replace("127.", "user@127."),
    ] {
        assert!(launch_url(&bad).is_err());
    }
}
