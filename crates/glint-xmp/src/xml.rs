//! Just enough XML and RDF to find `xmp:Rating` and remember exactly which bytes it occupies.

use crate::Mark;
use std::ops::Range;

const XMP_URI: &[u8] = b"http://ns.adobe.com/xap/1.0/";
const RDF_URI: &[u8] = b"http://www.w3.org/1999/02/22-rdf-syntax-ns#";
/// Far above any real sidecar; keeps hostile files from making lookups slow.
const MAX_DEPTH: usize = 256;
const MAX_BINDINGS: usize = 512;

/// The first usable rating of the picture itself.
pub fn rating(src: &[u8]) -> Option<Mark> {
    scan(src, true).ratings.iter().find_map(|slot| slot.mark(src))
}

/// `src` with the rating set to `number`, all other bytes untouched. `None` if it is not intact XMP.
pub fn set_rating(src: &[u8], number: i8) -> Option<Vec<u8>> {
    let found = scan(src, false);
    if !found.intact {
        return None;
    }
    let mut out = Vec::with_capacity(src.len() + 96);
    let mut copied = 0;
    if found.ratings.is_empty() {
        let Insert { at, separator, prefix, declare } = found.insert?;
        let sep = String::from_utf8_lossy(&src[separator]).into_owned();
        let sep = if sep.is_empty() { " " } else { &sep };
        out.extend_from_slice(&src[..at]);
        if declare {
            out.extend_from_slice(format!("{sep}xmlns:{prefix}=\"").as_bytes());
            out.extend_from_slice(XMP_URI);
            out.push(b'"');
        }
        out.extend_from_slice(format!("{sep}{prefix}:Rating=\"{number}\"").as_bytes());
        copied = at;
    }
    for slot in found.ratings {
        match slot {
            Slot::Value(range) => {
                out.extend_from_slice(&src[copied..range.start]);
                out.extend_from_slice(number.to_string().as_bytes());
                copied = range.end;
            }
            Slot::EmptyElement { slash, name } => {
                out.extend_from_slice(&src[copied..slash]);
                out.extend_from_slice(format!(">{number}</").as_bytes());
                out.extend_from_slice(&src[name]);
                copied = slash + 1;
            }
            Slot::Structured => return None,
        }
    }
    out.extend_from_slice(&src[copied..]);
    Some(out)
}

enum Slot {
    /// The value without surrounding white space.
    Value(Range<usize>),
    /// `<xmp:Rating/>`; `slash` is the offset of the `/`.
    EmptyElement { slash: usize, name: Range<usize> },
    /// An element holding markup instead of a plain number.
    Structured,
}

impl Slot {
    fn mark(&self, src: &[u8]) -> Option<Mark> {
        let Self::Value(range) = self else { return None };
        let text = std::str::from_utf8(src.get(range.clone())?).ok()?;
        if !text.bytes().all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b)) {
            return None;
        }
        text.parse().ok().map(Mark::from_number)
    }
}

/// Where and how to add a rating to the first top-level `rdf:Description`.
struct Insert {
    at: usize,
    separator: Range<usize>,
    prefix: String,
    declare: bool,
}

struct Scan {
    ratings: Vec<Slot>,
    insert: Option<Insert>,
    /// Every element was closed and nothing was malformed.
    intact: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Ns {
    Xmp,
    Rdf,
    Other,
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Rdf,
    /// An `rdf:Description` directly inside `rdf:RDF`: it describes the picture, not a nested resource.
    Description,
    /// Holds the offset where the element's content starts.
    Rating(usize),
    Other,
}

struct Frame {
    name: Range<usize>,
    role: Role,
    outer_bindings: usize,
}

struct Attr {
    name: Range<usize>,
    value: Range<usize>,
}

struct Bindings<'a> {
    src: &'a [u8],
    list: Vec<(Range<usize>, Ns)>,
}

impl Bindings<'_> {
    fn get(&self, prefix: &[u8]) -> Option<Ns> {
        self.list.iter().rev().find(|(p, _)| &self.src[p.clone()] == prefix).map(|&(_, ns)| ns)
    }

    /// Undeclared `xmp`, `xap` and `rdf` prefixes are taken at face value.
    fn resolve(&self, prefix: &[u8]) -> Ns {
        self.get(prefix).unwrap_or(match prefix {
            b"xmp" | b"xap" => Ns::Xmp,
            b"rdf" => Ns::Rdf,
            _ => Ns::Other,
        })
    }

    /// A prefix usable for an XMP attribute here, and whether it must be declared first.
    fn xmp_prefix(&self) -> (String, bool) {
        for (range, ns) in self.list.iter().rev() {
            let prefix = &self.src[range.clone()];
            if *ns == Ns::Xmp && !prefix.is_empty() && self.get(prefix) == Some(Ns::Xmp) {
                if let Ok(prefix) = std::str::from_utf8(prefix) {
                    return (prefix.to_owned(), false);
                }
            }
        }
        let numbered = (1..).map(|n| format!("xmp{n}"));
        let free = ["xmp", "xap"].into_iter().map(str::to_owned).chain(numbered).find(|p| self.get(p.as_bytes()).is_none());
        (free.unwrap_or_else(|| "xmp".to_owned()), true)
    }
}

fn scan(src: &[u8], first_only: bool) -> Scan {
    let mut out = Scan { ratings: Vec::new(), insert: None, intact: false };
    out.intact = walk(src, first_only, &mut out).is_some();
    out
}

fn walk(src: &[u8], first_only: bool, out: &mut Scan) -> Option<()> {
    let mut stack: Vec<Frame> = Vec::new();
    let mut bindings = Bindings { src, list: Vec::new() };
    let mut attrs = Vec::new();
    let mut pos = 0;
    while let Some(open) = find_byte(src, pos, b'<') {
        let rest = &src[open..];
        if rest.starts_with(b"<?") {
            pos = after(src, open + 2, b"?>")?;
        } else if rest.starts_with(b"<!--") {
            pos = after(src, open + 4, b"-->")?;
        } else if rest.starts_with(b"<![CDATA[") {
            pos = after(src, open + 9, b"]]>")?;
        } else if rest.starts_with(b"<!") {
            let end = after(src, open, b">")?;
            if src[open..end].contains(&b'[') {
                return None;
            }
            pos = end;
        } else if rest.starts_with(b"</") {
            let name = name_at(src, open + 2)?;
            let end = skip_space(src, name.end);
            let frame = stack.pop()?;
            if src.get(end) != Some(&b'>') || src[name] != src[frame.name] {
                return None;
            }
            if let Role::Rating(start) = frame.role {
                let slot =
                    if src[start..open].contains(&b'<') { Slot::Structured } else { Slot::Value(trim(src, start..open)) };
                if push(out, slot, src, first_only) {
                    return Some(());
                }
            }
            bindings.list.truncate(frame.outer_bindings);
            pos = end + 1;
        } else {
            let name = name_at(src, open + 1)?;
            let (end, empty) = attributes(src, name.end, &mut attrs)?;
            let outer_bindings = bindings.list.len();
            for attr in &attrs {
                let full = &src[attr.name.clone()];
                let prefix = if full == b"xmlns" {
                    attr.name.end..attr.name.end
                } else if full.starts_with(b"xmlns:") {
                    attr.name.start + 6..attr.name.end
                } else {
                    continue;
                };
                let ns = match &src[attr.value.clone()] {
                    XMP_URI => Ns::Xmp,
                    RDF_URI => Ns::Rdf,
                    _ => Ns::Other,
                };
                bindings.list.push((prefix, ns));
            }
            if bindings.list.len() > MAX_BINDINGS || stack.len() >= MAX_DEPTH {
                return None;
            }

            let (prefix, local) = split_name(&src[name.clone()]);
            let role = match (local, stack.last().map(|f| f.role)) {
                (b"RDF", _) if bindings.resolve(prefix) == Ns::Rdf => Role::Rdf,
                (b"Description", Some(Role::Rdf)) if bindings.resolve(prefix) == Ns::Rdf => Role::Description,
                (b"Rating", Some(Role::Description)) if bindings.resolve(prefix) == Ns::Xmp => Role::Rating(end),
                _ => Role::Other,
            };
            if role == Role::Description {
                for attr in &attrs {
                    let (prefix, local) = split_name(&src[attr.name.clone()]);
                    if local == b"Rating" && !prefix.is_empty() && bindings.resolve(prefix) == Ns::Xmp {
                        let slot = Slot::Value(trim(src, attr.value.clone()));
                        if push(out, slot, src, first_only) {
                            return Some(());
                        }
                    }
                }
                if !first_only && out.insert.is_none() {
                    let (prefix, declare) = bindings.xmp_prefix();
                    let previous_end = attrs.iter().rev().nth(1).map_or(name.end, |a| a.value.end + 1);
                    let (at, separator) = match attrs.last() {
                        Some(last) => (last.value.end + 1, previous_end..last.name.start),
                        None => (name.end, name.end..name.end),
                    };
                    out.insert = Some(Insert { at, separator, prefix, declare });
                }
            }
            if empty {
                if matches!(role, Role::Rating(_)) {
                    out.ratings.push(Slot::EmptyElement { slash: end - 2, name });
                }
                bindings.list.truncate(outer_bindings);
            } else {
                stack.push(Frame { name, role, outer_bindings });
            }
            pos = end;
        }
    }
    stack.is_empty().then_some(())
}

/// Record a rating; true when the scan can stop.
fn push(out: &mut Scan, slot: Slot, src: &[u8], first_only: bool) -> bool {
    let done = first_only && slot.mark(src).is_some();
    out.ratings.push(slot);
    done
}

/// Collect the attributes from `pos` on. Returns the offset after the tag's `>` and whether it ended in `/>`.
fn attributes(src: &[u8], mut pos: usize, attrs: &mut Vec<Attr>) -> Option<(usize, bool)> {
    attrs.clear();
    loop {
        pos = skip_space(src, pos);
        match *src.get(pos)? {
            b'>' => return Some((pos + 1, false)),
            b'/' if src.get(pos + 1) == Some(&b'>') => return Some((pos + 2, true)),
            _ => {}
        }
        let name = name_at(src, pos)?;
        pos = skip_space(src, name.end);
        if *src.get(pos)? != b'=' {
            return None;
        }
        pos = skip_space(src, pos + 1);
        let quote = *src.get(pos)?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        let start = pos + 1;
        let end = start + src[start..].iter().position(|&b| b == quote || b == b'<')?;
        if src[end] != quote {
            return None;
        }
        attrs.push(Attr { name, value: start..end });
        pos = end + 1;
    }
}

fn name_at(src: &[u8], start: usize) -> Option<Range<usize>> {
    let rest = src.get(start..)?;
    let len = rest.iter().position(|&b| b.is_ascii_whitespace() || b"=<>/\"'".contains(&b))?;
    (len > 0).then_some(start..start + len)
}

fn split_name(name: &[u8]) -> (&[u8], &[u8]) {
    match name.iter().position(|&b| b == b':') {
        Some(colon) => (&name[..colon], &name[colon + 1..]),
        None => (b"", name),
    }
}

fn skip_space(src: &[u8], pos: usize) -> usize {
    pos + src[pos..].iter().take_while(|b| b.is_ascii_whitespace()).count()
}

fn trim(src: &[u8], range: Range<usize>) -> Range<usize> {
    let start = skip_space(&src[..range.end], range.start);
    let trailing = src[start..range.end].iter().rev().take_while(|b| b.is_ascii_whitespace()).count();
    start..range.end - trailing
}

fn find_byte(src: &[u8], from: usize, byte: u8) -> Option<usize> {
    src.get(from..)?.iter().position(|&b| b == byte).map(|i| from + i)
}

fn after(src: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    src.get(from..)?.windows(needle.len()).position(|w| w == needle).map(|i| from + i + needle.len())
}
