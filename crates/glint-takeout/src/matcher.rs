use crate::names::{self, is_cut_edited_word, is_edited_word, is_media, is_video, split_edited, split_ext, split_number, CUT_MIN};
use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

/// How many sidecars with the same cut name are weighed against each other for one file.
const CANDIDATES: usize = 64;

/// What belongs to one media file of a folder. The numbers are positions in the lists given to
/// [`match_sidecars`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Match {
    /// The sidecar.
    pub json: Option<usize>,
    /// The file this one is an edited copy of.
    pub edit_of: Option<usize>,
}

/// Finds the sidecar of every media file of one folder from the names alone.
///
/// `title` returns the title field of a sidecar. It is asked only where cut names leave a doubt. The result
/// does not depend on the order of the names.
pub fn match_sidecars(media: &[&str], json: &[&str], title: &mut dyn FnMut(usize) -> Option<String>) -> Vec<Match> {
    let mut matcher = Matcher::new(media, json, title);
    if !json.is_empty() {
        matcher.exact(true);
        matcher.exact(false);
        matcher.cut();
    }
    matcher.edited();
    if !json.is_empty() {
        matcher.companions();
    }
    matcher.found
}

/// The part of a folder that decides about `media`: only names for which this returns true can compete
/// with it or belong to it. Takes and compares lower-case names.
pub struct Kin {
    prefix: String,
    open: bool,
}

impl Kin {
    pub fn of(media: &str) -> Self {
        let stem = split_number(split_ext(media).0).0;
        let root = split_edited(stem).map_or(stem, |(root, _)| split_number(root).0);
        let mut end = root.len().min(CUT_MIN);
        while !root.is_char_boundary(end) {
            end -= 1;
        }
        Self { prefix: root[..end].to_owned(), open: root.len() >= CUT_MIN }
    }

    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    pub fn includes(&self, name: &str) -> bool {
        name.strip_prefix(self.prefix.as_str())
            .is_some_and(|rest| self.open || !rest.starts_with(char::is_alphanumeric))
    }
}

/// A media name, lower case, in its parts: `stem` `number` `ext`.
struct Media<'a> {
    raw: &'a str,
    full: String,
    /// Without the number.
    base: String,
    stem: usize,
    number: &'a str,
    video: bool,
}

impl<'a> Media<'a> {
    fn new(raw: &'a str) -> Self {
        let (stem, ext) = split_ext(raw);
        let (stem, number) = split_number(stem);
        let mut base = stem.to_lowercase();
        let stem = base.len();
        base.push_str(&ext.to_lowercase());
        Self { raw, full: raw.to_lowercase(), base, stem, number, video: is_video(Path::new(raw)) }
    }

    fn stem(&self) -> &str {
        &self.base[..self.stem]
    }

    fn ext(&self) -> &str {
        &self.base[self.stem..]
    }

    /// Whether `name` is this name without its number, in the same case.
    fn has_raw_base(&self, name: &str) -> bool {
        let (stem, ext) = split_ext(self.raw);
        name.strip_prefix(split_number(stem).0) == Some(ext)
    }
}

struct Reading<'a> {
    name: String,
    raw: &'a str,
    number: &'a str,
    cut: bool,
    json: usize,
}

struct Candidate {
    json: usize,
    same_number: bool,
    /// Bytes the two names have in common.
    common: usize,
    /// The end of the sidecar's name is missing, not that of the media name.
    json_cut: bool,
    /// The media name as the sidecar has it.
    body: String,
}

struct Matcher<'a, 't> {
    media: Rc<[Media<'a>]>,
    json: &'a [&'a str],
    /// Sorted by name.
    readings: Vec<Reading<'a>>,
    titles: HashMap<usize, Option<String>>,
    title: &'t mut dyn FnMut(usize) -> Option<String>,
    by_title: Option<HashMap<String, Vec<usize>>>,
    claimed: Vec<bool>,
    found: Vec<Match>,
}

impl<'a, 't> Matcher<'a, 't> {
    fn new(media: &[&'a str], json: &'a [&'a str], title: &'t mut dyn FnMut(usize) -> Option<String>) -> Self {
        let mut readings: Vec<_> = json
            .iter()
            .enumerate()
            .flat_map(|(json, name)| {
                let to_own = move |r: names::Reading<'a>| Reading {
                    name: r.name,
                    raw: r.raw,
                    number: r.number,
                    cut: r.cut,
                    json,
                };
                names::readings(name).into_iter().map(to_own)
            })
            .collect();
        readings.sort_by(|a, b| (&a.name, a.number, json[a.json]).cmp(&(&b.name, b.number, json[b.json])));
        Self {
            media: media.iter().map(|m| Media::new(m)).collect(),
            json,
            readings,
            titles: HashMap::new(),
            title,
            by_title: None,
            claimed: vec![false; json.len()],
            found: vec![Match::default(); media.len()],
        }
    }

    fn assign(&mut self, media: usize, json: usize) {
        self.claimed[json] = true;
        self.found[media].json = Some(json);
    }

    /// The positions of files that still have no sidecar, in an order that does not depend on the input's.
    fn open(&self) -> Vec<usize> {
        let mut open: Vec<_> = (0..self.media.len()).filter(|&m| self.found[m].json.is_none()).collect();
        open.sort_by_key(|&m| self.rank(m));
        open
    }

    fn rank(&self, media: usize) -> (bool, usize, &'a str) {
        let m = &self.media[media];
        (m.video, m.raw.len(), m.raw)
    }

    fn named(&self, name: &str) -> &[Reading<'a>] {
        let from = self.readings.partition_point(|r| r.name.as_str() < name);
        let len = self.readings[from..].partition_point(|r| r.name == name);
        &self.readings[from..from + len]
    }

    /// Sidecars that carry the whole name: `IMG_1(1).jpg.json`, then `IMG_1.jpg(1).json`.
    fn exact(&mut self, same_case: bool) {
        for i in self.open() {
            let m = &self.media[i];
            let free = |r: &&Reading| !self.claimed[r.json];
            let whole = self
                .named(&m.full)
                .iter()
                .filter(free)
                .find(|r| r.number.is_empty() && (!same_case || r.raw == m.raw));
            let numbered = || {
                let mut list = self.named(&m.base).iter().filter(free);
                list.find(|r| r.number == m.number && (!same_case || m.has_raw_base(r.raw)))
            };
            if let Some(json) = whole.or_else(numbered).map(|r| r.json) {
                self.assign(i, json);
            }
        }
    }

    /// Sidecars whose name, or whose media file's name, lost its end.
    fn cut(&mut self) {
        let mut pairs = Vec::new();
        let media = self.media.clone();
        for i in self.open() {
            for c in self.candidates(&media[i], false) {
                let (agrees, precise) = self.judge(&media[i], &c);
                if agrees > 0 {
                    pairs.push((Reverse((agrees, c.same_number, c.common, precise, c.json_cut)), i, c.json));
                }
            }
        }
        pairs.sort_by(|a, b| {
            let names = |p: &(_, usize, usize)| (self.rank(p.1), self.json[p.2]);
            a.0.cmp(&b.0).then_with(|| names(a).cmp(&names(b)))
        });
        for (_, media, json) in pairs {
            if self.found[media].json.is_none() && !self.claimed[json] {
                self.assign(media, json);
            }
        }
    }

    fn candidates(&mut self, m: &Media, claimed_too: bool) -> Vec<Candidate> {
        let number = m.number;
        let mut list = Vec::new();
        let mut crowded = false;
        let mut add = |hits: &[Reading], wanted: &str, any_number: bool, common: usize, json_cut: bool| {
            let free = |r: &&Reading| claimed_too || !self.claimed[r.json];
            let fitting = |same: bool| {
                hits.iter().filter(free).filter(move |r| (r.number == wanted) == same && (same || any_number))
            };
            let chosen = fitting(true).chain(fitting(false)).take(CANDIDATES + 1);
            let before = list.len();
            list.extend(chosen.map(|r| Candidate {
                json: r.json,
                same_number: r.number == wanted,
                common,
                json_cut,
                body: r.name.clone(),
            }));
            crowded |= list.len() - before > CANDIDATES;
        };

        for end in (m.stem.min(CUT_MIN)..m.base.len()).filter(|&e| e > 0 && m.base.is_char_boundary(e)) {
            add(self.named(&m.base[..end]), number, end >= CUT_MIN, end, true);
        }
        if !number.is_empty() {
            let whole_stem = m.full.len() - m.ext().len();
            let from = whole_stem.min(CUT_MIN.max(m.stem + 1));
            for end in (from..m.full.len()).filter(|&e| m.full.is_char_boundary(e)) {
                add(self.named(&m.full[..end]), "", false, end, true);
            }
        }
        if m.stem >= CUT_MIN {
            let from = self.readings.partition_point(|r| r.name.as_str() <= m.stem());
            let longer = self.readings[from..].iter().take_while(|r| r.name.starts_with(m.stem()));
            for r in longer.filter(|r| r.cut).take(CANDIDATES) {
                add(std::slice::from_ref(r), number, true, m.stem, false);
            }
        }
        if crowded {
            self.add_by_title(m, claimed_too, &mut list);
        }
        list
    }

    /// Many sidecars share this cut name: look the right ones up instead of comparing them all.
    fn add_by_title(&mut self, m: &Media, claimed_too: bool, list: &mut Vec<Candidate>) {
        if self.by_title.is_none() {
            let mut index: HashMap<String, Vec<usize>> = HashMap::new();
            let cut = |r: &&Reading| r.cut && r.name.len() >= CUT_MIN;
            let long: Vec<_> = self.readings.iter().enumerate().filter(|(_, r)| cut(r)).map(|(i, _)| i).collect();
            for reading in long {
                if let Some(title) = self.title_of(self.readings[reading].json) {
                    index.entry(title.to_owned()).or_default().push(reading);
                }
            }
            self.by_title = Some(index);
        }
        let index = self.by_title.as_ref();
        let mut names = vec![&m.base, &m.full];
        names.dedup();
        for name in names {
            let hits = index.and_then(|index| index.get(name)).map_or(&[][..], Vec::as_slice);
            for r in hits.iter().map(|&r| &self.readings[r]).filter(|r| name.starts_with(&r.name)) {
                if claimed_too || !self.claimed[r.json] {
                    let same_number = r.number == m.number;
                    let body = r.name.clone();
                    list.push(Candidate { json: r.json, same_number, common: body.len(), json_cut: true, body });
                    if same_number {
                        break;
                    }
                }
            }
        }
    }

    fn title_of(&mut self, json: usize) -> Option<&str> {
        let read = &mut self.title;
        let title = self.titles.entry(json).or_insert_with(|| read(json).map(|t| unescape(&t).to_lowercase()));
        title.as_deref()
    }

    /// Asks the sidecar's title. First: 0 if it names another file, 1 if it says nothing, 2 if it agrees.
    /// Second: whether it agrees to the letter.
    fn judge(&mut self, m: &Media, candidate: &Candidate) -> (u8, bool) {
        judge_title(self.title_of(candidate.json), m.stem(), m.ext(), &m.full, &candidate.body)
    }

    /// Edited copies share the sidecar of their original.
    fn edited(&mut self) {
        let media = self.media.clone();
        let mut originals: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
        let mut order: Vec<_> = (0..media.len()).collect();
        order.sort_by_key(|&m| self.rank(m));
        for &i in &order {
            originals.entry((media[i].stem(), media[i].number)).or_default().push(i);
        }

        let mut updates = Vec::new();
        for i in self.open() {
            let m = &media[i];
            let Some((root, word)) = split_edited(m.stem()) else { continue };
            let (root, number) = if m.number.is_empty() { split_number(root) } else { (root, m.number) };
            let of_kind = |o: &&usize| media[**o].video == m.video && **o != i;
            let candidates = || originals.get(&(root, number)).into_iter().flatten().filter(of_kind);
            let original = candidates().min_by_key(|&&o| media[o].ext() != m.ext()).copied();
            let shared = original.and_then(|o| self.found[o].json);
            updates.push((i, original, shared, format!("{root}{number}{}", m.ext()), word));
        }
        for (i, original, shared, name, word) in updates {
            let json = shared.or_else(|| self.lookup(&name, is_cut_edited_word(word)));
            if let Some(json) = json {
                self.assign(i, json);
            }
            if json.is_some() || is_edited_word(word) {
                self.found[i].edit_of = original;
            }
        }
    }

    /// The sidecar of a file that is not in the folder, whether or not another file uses it too. `sure` means
    /// that the name is certainly that of an original, so a cut sidecar name may be trusted.
    fn lookup(&mut self, name: &str, sure: bool) -> Option<usize> {
        let absent = Media::new(name);
        let whole = self.named(&absent.full).iter().find(|r| r.number.is_empty());
        let numbered = || self.named(&absent.base).iter().find(|r| r.number == absent.number);
        if let Some(r) = whole.or_else(numbered) {
            return Some(r.json);
        }
        if let Some(json) = self.other_type(absent.stem(), absent.number, absent.video) {
            return Some(json);
        }

        let mut best = None;
        for c in self.candidates(&absent, true) {
            let (agrees, precise) = self.judge(&absent, &c);
            let vague = !sure && !precise && absent.stem >= CUT_MIN;
            if agrees == 0 || vague || (agrees == 1 && self.claimed[c.json]) {
                continue;
            }
            let score = (agrees, c.same_number, c.common, precise);
            if best.as_ref().is_none_or(|(top, _)| score > *top) {
                best = Some((score, c.json));
            }
        }
        best.map(|(_, json)| json)
    }

    /// `IMG_1.heic.json` for `IMG_1` as another type of picture.
    fn other_type(&self, stem: &str, number: &str, video: bool) -> Option<usize> {
        let prefix = format!("{stem}.");
        let from = self.readings.partition_point(|r| r.name < prefix);
        self.readings[from..]
            .iter()
            .take_while(|r| r.name.starts_with(&prefix))
            .find(|r| {
                r.number == number
                    && split_ext(&r.name).0 == stem
                    && is_media(&r.name)
                    && is_video(Path::new(&r.name)) == video
            })
            .map(|r| r.json)
    }

    /// The clip of a motion or live photo has no sidecar of its own and uses that of the picture. A picture
    /// that was converted takes the sidecar of the other type if nobody else does.
    fn companions(&mut self) {
        let mut pictures: HashMap<(&str, &str), usize> = HashMap::new();
        for (i, m) in self.media.iter().enumerate() {
            if let (false, Some(json)) = (m.video, self.found[i].json) {
                let slot = pictures.entry((m.stem(), m.number)).or_insert(json);
                if self.json[json] < self.json[*slot] {
                    *slot = json;
                }
            }
        }
        let mut updates = Vec::new();
        for i in self.open() {
            let m = &self.media[i];
            let json = if m.video {
                let picture = |stem: &str| {
                    let known = pictures.get(&(stem, m.number)).copied();
                    known.or_else(|| self.other_type(stem, m.number, false))
                };
                picture(m.stem()).or_else(|| picture(&m.base))
            } else {
                self.other_type(m.stem(), m.number, false).filter(|&j| !self.claimed[j])
            };
            updates.extend(json.map(|json| (i, json, m.video)));
        }
        for (media, json, share) in updates {
            if share || !self.claimed[json] {
                self.assign(media, json);
            }
        }
    }
}

fn judge_title(title: Option<&str>, stem: &str, ext: &str, full: &str, body: &str) -> (u8, bool) {
    let Some(title) = title.filter(|t| !t.is_empty()) else { return (1, false) };
    let rest = loosely_strip(title, stem);
    if rest == Some(ext) || loosely_strip(title, full) == Some("") {
        return (2, true);
    }
    let cut_or_bare = |rest: &str| {
        rest.is_empty() || (stem.len() >= CUT_MIN && (rest.ends_with(ext) || !is_media(title)))
    };
    if rest.is_some_and(cut_or_bare) {
        (2, false)
    } else if loosely_strip(title, body).is_some() {
        (0, false)
    } else {
        (1, false)
    }
}

/// What follows `name` in `title`. Characters a file name cannot hold were exported as `_`.
fn loosely_strip<'t>(title: &'t str, name: &str) -> Option<&'t str> {
    let mut rest = title.chars();
    for c in name.chars() {
        let t = rest.next()?;
        if t != c && c != '_' {
            return None;
        }
    }
    Some(rest.as_str())
}

fn unescape(title: &str) -> Cow<'_, str> {
    if !title.contains('&') {
        return Cow::Borrowed(title);
    }
    let plain = title.replace("&#39;", "'").replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">");
    Cow::Owned(plain.replace("&amp;", "&"))
}
