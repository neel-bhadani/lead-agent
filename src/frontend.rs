//! The built React files from frontend/dist. They are read once on start, so a request
//! can never reach another file, and a new build needs a restart.
//!
//! Without a build the old pages in templates/ are shown.

use std::collections::HashMap;
use std::path::Path;

use axum::body::Bytes;
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};

use crate::web::{App, WebModel};
use std::sync::Arc;

pub const FOLDER: &str = "frontend/dist";
/// Vite puts a hash of the content in each script and stylesheet, so a file never changes.
const KEEP_FOREVER: HeaderValue = HeaderValue::from_static("public, max-age=31536000, immutable");
/// The fonts, the sky and the icons keep their names, because the pages made by Rust use them
/// too. So browsers ask again after a day.
const KEEP_FOR_A_DAY: HeaderValue = HeaderValue::from_static("public, max-age=86400");

struct Asset {
    kind: &'static str,
    plain: Bytes,
    /// The same file made smaller with Brotli, if the build made one.
    brotli: Option<Bytes>,
}

/// Empty if nothing was built.
#[derive(Default)]
pub struct Frontend {
    index: Option<Bytes>,
    /// The main page with all its text in the HTML, for search engines.
    landing: Option<Bytes>,
    assets: HashMap<String, Asset>,
}

impl Frontend {
    pub fn load(folder: &Path) -> Self {
        let Ok(index) = std::fs::read(folder.join("index.html")) else {
            return Self::default();
        };
        let mut assets = HashMap::new();
        for entry in std::fs::read_dir(folder.join("assets"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let (Some(kind), Ok(plain)) = (kind_of(&name), std::fs::read(&path)) else {
                continue;
            };
            let brotli = std::fs::read(path.with_file_name(format!("{name}.br")));
            let asset = Asset {
                kind,
                plain: plain.into(),
                brotli: brotli.ok().map(Bytes::from),
            };
            assets.insert(name, asset);
        }
        Self {
            index: Some(index.into()),
            landing: std::fs::read(folder.join("landing.html"))
                .ok()
                .map(Bytes::from),
            assets,
        }
    }

    pub fn is_built(&self) -> bool {
        self.index.is_some()
    }

    /// The page that starts React, or None if the old page must be shown. React decides
    /// from the address what to show, so this is the same for every page.
    pub fn page(&self, status: StatusCode) -> Option<Response> {
        let index = self.index.clone()?;
        Some((status, Html(index)).into_response())
    }

    /// The main page. Without its own file, React makes it in the browser.
    pub fn landing(&self) -> Option<Response> {
        let page = self.landing.clone().or_else(|| self.index.clone())?;
        Some(Html(page).into_response())
    }
}

/// None for files that a browser has no use for.
fn kind_of(name: &str) -> Option<&'static str> {
    Some(match name.rsplit_once('.')?.1 {
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "woff2" => "font/woff2",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

pub async fn asset<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    UrlPath(name): UrlPath<String>,
    headers: HeaderMap,
) -> Response {
    let Some(asset) = app.frontend.assets.get(&name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let accepted = headers.get(header::ACCEPT_ENCODING);
    let accepts_brotli = accepted
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.split(',').any(|part| part.trim() == "br"));
    let mut response = match &asset.brotli {
        Some(brotli) if accepts_brotli => {
            let encoding = [(header::CONTENT_ENCODING, "br")];
            (encoding, brotli.clone()).into_response()
        }
        _ => asset.plain.clone().into_response(),
    };
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(asset.kind));
    let has_hash = matches!(name.rsplit_once('.'), Some((_, "js" | "css")));
    let keep = if has_hash {
        KEEP_FOREVER
    } else {
        KEEP_FOR_A_DAY
    };
    headers.insert(header::CACHE_CONTROL, keep);
    headers.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    response
}
