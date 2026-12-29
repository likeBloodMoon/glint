use crate::check_size;
use flate2::read::GzDecoder;
use glint_core::{GlintError, ImageData, Result};
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{FontdbResolver, Group, ImageHrefResolver, ImageKind, Node, Options, Resolvers, Size, Tree};
use std::borrow::Cow;
use std::io::Read;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

const GZIP: &[u8] = &[0x1f, 0x8b];
const MIN_LONGEST: f64 = 2048.0;
const MAX_LONGEST: f64 = 8192.0;
const MAX_TEXT: u64 = 128 << 20;
const MAX_LAYER_BYTES: u64 = 3 << 30;
const MAX_EMBEDDED_PIXELS: usize = 64 << 20;
const MAX_NESTED_SVG: u32 = 4;
const STACK: usize = 64 << 20;

pub fn is_svg(bytes: &[u8]) -> bool {
    if bytes.starts_with(GZIP) {
        let mut head = Vec::new();
        // An error only means the input stops early, what was unpacked before it still counts.
        let _ = GzDecoder::new(bytes).take(64 << 10).read_to_end(&mut head);
        root_tag(&head).is_some()
    } else {
        root_tag(bytes).is_some()
    }
}

pub fn probe(bytes: &[u8]) -> Result<(u32, u32)> {
    let text = read_text(bytes)?;
    on_big_stack(|| {
        // Without a stated size the document is as large as its content, so that needs a real parse.
        let tree = if root_tag(text.as_bytes()).is_some_and(states_size) {
            let no_images = ImageHrefResolver {
                resolve_data: Box::new(|_, _, _, _| None),
                resolve_string: Box::new(|_, _, _| None),
            };
            parse(&text, &Resolvers { image_href: no_images, ..Resolvers::default() })?
        } else {
            parse(&text, &resolvers())?
        };
        raster_size(tree.size(), None)
    })
}

pub fn decode(bytes: &[u8], max_dimension: Option<u32>) -> Result<ImageData> {
    let text = read_text(bytes)?;
    on_big_stack(|| {
        let tree = parse(&text, &resolvers())?;
        let size = tree.size();
        let (width, height) = raster_size(size, max_dimension)?;
        if layers(tree.root()) * width as u64 * height as u64 * 4 > MAX_LAYER_BYTES {
            return Err(GlintError::unsupported("SVG with too many nested layers"));
        }
        let mut pixmap = Pixmap::new(width, height).ok_or_else(|| GlintError::decode("the SVG has no size"))?;
        let scale = Transform::from_scale(width as f32 / size.width(), height as f32 / size.height());
        resvg::render(&tree, scale, &mut pixmap.as_mut());
        ImageData::from_rgba(width, height, pixmap.take_demultiplied())
    })
}

/// Parsing and rendering recurse with the nesting of the document.
fn on_big_stack<T: Send>(f: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    std::thread::scope(|s| {
        let worker = std::thread::Builder::new().name("svg".into()).stack_size(STACK).spawn_scoped(s, f)?;
        worker.join().unwrap_or_else(|_| Err(GlintError::decode("the SVG is damaged")))
    })
}

fn parse(text: &str, resolvers: &Resolvers) -> Result<Tree> {
    Tree::from_str(text, &Options::default(), resolvers).map_err(|e| GlintError::decode(e.to_string()))
}

fn raster_size(size: Size, max_dimension: Option<u32>) -> Result<(u32, u32)> {
    let (w, h) = (size.width() as f64, size.height() as f64);
    let longest = w.max(h);
    let target = longest.clamp(MIN_LONGEST, MAX_LONGEST).min(max_dimension.map_or(MAX_LONGEST, f64::from));
    let side = |v: f64| (v * target / longest).round().max(1.0) as u32;
    check_size(side(w), side(h))
}

/// Embedded data: pictures only, and system fonts that load when the first text asks for one.
fn resolvers() -> Resolvers<'static> {
    static FONTS: OnceLock<FontdbResolver> = OnceLock::new();
    let default = ImageHrefResolver::default_data_resolver();
    let depth = AtomicU32::new(0);
    let resolve_data = move |mime: &str, data: Arc<Vec<u8>>, opt: &Options, resolvers: &Resolvers| {
        let vector = mime == "image/svg+xml" || (mime == "text/plain" && is_svg(&data));
        if !vector {
            let size = imagesize::blob_size(&data).ok()?;
            let fits = size.width.checked_mul(size.height)? <= MAX_EMBEDDED_PIXELS;
            return if fits { default(mime, data, opt, resolvers) } else { None };
        }
        if depth.load(Ordering::Relaxed) >= MAX_NESTED_SVG {
            return None;
        }
        let data = if data.starts_with(GZIP) { Arc::new(gunzip(&data).ok()?) } else { data };
        depth.fetch_add(1, Ordering::Relaxed);
        let image = default(mime, data, opt, resolvers);
        depth.fetch_sub(1, Ordering::Relaxed);
        image
    };
    Resolvers {
        image_href: ImageHrefResolver {
            resolve_data: Box::new(resolve_data),
            resolve_string: Box::new(|_, _, _| None),
        },
        font: FONTS.get_or_init(FontdbResolver::system),
    }
}

/// Upper bound on the full-size pixmaps alive at once while drawing `group`.
fn layers(group: &Group) -> u64 {
    let clip = group.clip_path().map_or(0, |c| 1 + layers(c.root()));
    let mask = group.mask().map_or(0, |m| 1 + layers(m.root()));
    let inner = group
        .children()
        .iter()
        .map(|node| match node {
            Node::Group(g) => layers(g),
            Node::Image(img) => match img.kind() {
                ImageKind::SVG(tree) => layers(tree.root()),
                _ => 0,
            },
            _ => 0,
        })
        .max()
        .unwrap_or(0);
    // The group's own pixmap, or the canvas itself, plus whichever stage needs the most on top.
    1 + inner.max(clip).max(mask) - u64::from(!group.should_isolate() && inner > 0)
}

fn read_text(bytes: &[u8]) -> Result<Cow<'_, str>> {
    let raw = if bytes.starts_with(GZIP) { Cow::Owned(gunzip(bytes)?) } else { Cow::Borrowed(bytes) };
    if raw.len() as u64 > MAX_TEXT {
        return Err(GlintError::unsupported("SVG file is too large"));
    }
    // Text that is not UTF-8 is nearly always Latin-1 from an old editor.
    let latin1 = |b: &[u8]| b.iter().map(|&b| b as char).collect::<String>();
    Ok(match raw {
        Cow::Borrowed(b) => std::str::from_utf8(b).map_or_else(|_| latin1(b).into(), Cow::Borrowed),
        Cow::Owned(b) => String::from_utf8(b).unwrap_or_else(|e| latin1(e.as_bytes())).into(),
    })
}

fn gunzip(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    GzDecoder::new(bytes)
        .take(MAX_TEXT + 1)
        .read_to_end(&mut out)
        .map_err(|e| GlintError::decode(format!("damaged .svgz: {e}")))?;
    if out.len() as u64 > MAX_TEXT {
        return Err(GlintError::unsupported("SVG file is too large"));
    }
    Ok(out)
}

/// The `<svg ...` start tag if that is the root element, skipping the XML declaration, comments and DOCTYPE.
fn root_tag(bytes: &[u8]) -> Option<&[u8]> {
    let mut rest = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    loop {
        rest = rest.trim_ascii_start();
        if rest.starts_with(b"<?") {
            rest = after(rest, b"?>")?;
        } else if rest.starts_with(b"<!--") {
            rest = after(&rest[4..], b"-->")?;
        } else if rest.starts_with(b"<!DOCTYPE") {
            let subset = rest.iter().position(|&b| b == b'[');
            let close = rest.iter().position(|&b| b == b'>')?;
            rest = match subset {
                Some(open) if open < close => after(after(&rest[open..], b"]")?, b">")?,
                _ => &rest[close + 1..],
            };
        } else {
            break;
        }
    }
    let tag = rest.strip_prefix(b"<")?;
    let name_end = tag.iter().position(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/'))?;
    let name = &tag[..name_end];
    let local = name.iter().position(|&b| b == b':').map_or(name, |i| &name[i + 1..]);
    (local == b"svg").then(|| &tag[..tag.iter().position(|&b| b == b'>').unwrap_or(tag.len())])
}

fn after<'a>(bytes: &'a [u8], end: &[u8]) -> Option<&'a [u8]> {
    bytes.windows(end.len()).position(|w| w == end).map(|i| &bytes[i + end.len()..])
}

fn states_size(tag: &[u8]) -> bool {
    let has = |s: &[u8]| tag.windows(s.len()).any(|w| w == s);
    has(b"viewBox") || (has(b" width=") && has(b" height=") && !has(b"%"))
}
