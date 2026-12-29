use super::Random;
use crate::matcher::{match_sidecars, Kin, Match};

/// Sidecar name, or "-", for every media file. Each sidecar is a name and a title ("" if unknown).
fn pairs(media: &[&str], json: &[(&str, &str)]) -> Vec<String> {
    let names: Vec<_> = json.iter().map(|j| j.0).collect();
    let mut title = |i: usize| Some(json[i].1.to_owned()).filter(|t| !t.is_empty());
    let found = match_sidecars(media, &names, &mut title);
    let result: Vec<_> = found.iter().map(|m| m.json.map_or("-", |j| names[j]).to_owned()).collect();

    let (media_back, json_back): (Vec<_>, Vec<_>) =
        (media.iter().rev().copied().collect(), json.iter().rev().copied().collect::<Vec<_>>());
    let names: Vec<_> = json_back.iter().map(|j| j.0).collect();
    let mut title = |i: usize| Some(json_back[i].1.to_owned()).filter(|t| !t.is_empty());
    let back = match_sidecars(&media_back, &names, &mut title);
    let back: Vec<_> = back.iter().rev().map(|m| m.json.map_or("-", |j| names[j]).to_owned()).collect();
    assert_eq!(result, back, "depends on the order of the names");
    result
}

fn one(media: &str, json: &str) -> bool {
    pairs(&[media], &[(json, "")]) == [json]
}

fn edits(media: &[&str], json: &[&str]) -> Vec<Option<usize>> {
    match_sidecars(media, json, &mut |_| None).iter().map(|m| m.edit_of).collect()
}

#[test]
fn whole_names() {
    for json in [
        "IMG_1.jpg.json",
        "IMG_1.jpg.JSON",
        "IMG_1.JPG.json",
        "IMG_1.jpg.supplemental-metadata.json",
        "IMG_1.jpg.supplemental-metadat.json",
        "IMG_1.jpg.supplemental-me.json",
        "IMG_1.jpg.suppl.json",
        "IMG_1.jpg.s.json",
        "IMG_1.jpg..json",
        "IMG_1.jpg.sup-meta.json",
        "IMG_1.json",
        "IMG_1.jp.json",
        "IMG_1..json",
    ] {
        assert!(one("IMG_1.jpg", json), "{json}");
    }
    for json in [
        "IMG_10.jpg.json",
        "IMG_.json",
        "IMG.json",
        "IMG_1.png.supplemental-metadata(1).json",
        "IMG_1.jpg(1).json",
        "IMG_1(1).json",
        "IMG_1.jpg.xmp.json",
        "metadata.json",
        ".json",
        "IMG_1.jpg",
    ] {
        assert!(!one("IMG_1.jpg", json), "{json}");
    }
    assert!(!one("metadata.jpg", "metadata.json"));
}

#[test]
fn supplement_cut_at_every_length() {
    let suffix = ".supplemental-metadata";
    for len in 0..=suffix.len() {
        let cut = &suffix[..len];
        let plain = format!("IMG_1.jpg{cut}.json");
        let numbered = format!("IMG_1.jpg{cut}(1).json");
        let found = pairs(&["IMG_1.jpg", "IMG_1(1).jpg"], &[(&plain, ""), (&numbered, "")]);
        assert_eq!(found, [plain, numbered]);
    }
}

#[test]
fn numbered_duplicates() {
    for json in [
        "IMG_1.jpg(1).json",
        "IMG_1.jpg.supplemental-metadata(1).json",
        "IMG_1(1).jpg.json",
        "IMG_1(1).jpg.supplemental-metadata.json",
        "IMG_1(1).json",
        "IMG_1(1).j.json",
    ] {
        assert!(one("IMG_1(1).jpg", json), "{json}");
    }
    for json in ["IMG_1.jpg.json", "IMG_1.jpg(2).json", "IMG_1.json", "IMG_1.jpg(11).json"] {
        assert!(!one("IMG_1(1).jpg", json), "{json}");
    }
    assert!(one("IMG_1 (2).jpg", "IMG_1.jpg (2).json"));
    let media = ["a.jpg", "a(1).jpg", "a(2).jpg", "a(10).jpg"];
    let json = ["a.jpg.json", "a.jpg(1).json", "a.jpg(2).json", "a.jpg(10).json"];
    assert_eq!(pairs(&media, &json.map(|j| (j, "a.jpg"))), json);
    // The bracket can also be part of the original name.
    let json = [("a.jpg(1).json", "a.jpg"), ("a(1).jpg.json", "a(1).jpg")];
    assert_eq!(pairs(&["a(1).jpg"], &json), ["a(1).jpg.json"]);
}

#[test]
fn cut_to_46_characters() {
    let stem = "Screenshot_20230101-101112_Some very long application name";
    for len in (40..=stem.len()).filter(|&len| !stem[..len].ends_with(' ')) {
        let media = format!("{}.jpg", &stem[..len]);
        let json = format!("{}.json", &media[..media.len().min(46)]);
        assert!(one(&media, &json), "{media} {json}");
        assert_eq!(pairs(&[&media], &[(&json, &media)]), [json.as_str()]);
        let numbered = format!("{}(1).json", &media[..media.len().min(46)]);
        let duplicate = format!("{}(1).jpg", &stem[..len]);
        assert_eq!(pairs(&[&duplicate, &media], &[(&json, &media), (&numbered, &media)]), [&*numbered, &*json]);
    }
}

#[test]
fn both_names_cut() {
    let title = format!("{}.jpg", "abcdefghij".repeat(9));
    let media = format!("{}.jpg", &title[..43]);
    let json = format!("{}.json", &title[..46]);
    assert_eq!(pairs(&[&media], &[(&json, &title)]), [json.as_str()]);
    assert_eq!(pairs(&[&media], &[(&json, "")]), [json.as_str()]);
}

#[test]
fn cut_names_in_other_scripts() {
    let stem: String = "Családi nyaralás a Balatonnál – őszi szünet képei 写真 📷 és még több".into();
    let cut: String = stem.chars().take(46).collect();
    assert!(one(&format!("{stem}.jpg"), &format!("{cut}.json")));
    assert!(one(&format!("{stem}.jpg"), &format!("{cut}\u{fffd}.json")));
}

#[test]
fn titles_settle_equal_beginnings() {
    let common = "0123456789012345678901234567890123456789012345";
    let (x, y) = (format!("{common}-x.jpg"), format!("{common}-y.jpg"));
    let (first, second) = (format!("{common}.json"), format!("{common}(1).json"));
    assert_eq!(pairs(&[&x, &y], &[(&first, &y), (&second, &x)]), [&*second, &*first]);
    assert_eq!(pairs(&[&x, &y], &[(&first, &x), (&second, &y)]), [&*first, &*second]);
    assert_eq!(pairs(&[&x], &[(&first, &y)]), ["-"], "belongs to a file that is missing");
    assert_eq!(pairs(&[&x, &y], &[(&first, &y)]), ["-", &*first]);
    assert_eq!(pairs(&["IMG_1.jpg", "IMG_1.png"], &[("IMG_1.json", "IMG_1.png")]), ["-", "IMG_1.json"]);

    let escaped = format!("{common} Tom &amp; Jerry&#39;s.jpg");
    let exported = format!("{common} Tom _ Jerry_s.jpg");
    let other = format!("{common} Tom.jpg");
    let json = [(&*first, &*escaped), (&*second, &*other)];
    assert_eq!(pairs(&[&exported, &other], &json), [&*first, &*second]);
}

#[test]
fn many_files_with_one_beginning() {
    let common = "0123456789012345678901234567890123456789012345";
    let count = 3000;
    let media: Vec<_> = (0..count).map(|i| format!("{common}{i:05}.jpg")).collect();
    let json: Vec<_> = (0..count).map(|i| format!("{common}({i}).json")).collect();
    let (media_names, json_names): (Vec<_>, Vec<_>) =
        (media.iter().map(String::as_str).collect(), json.iter().map(String::as_str).collect());
    let found = match_sidecars(&media_names, &json_names, &mut |i| Some(media[count - 1 - i].clone()));
    for (i, m) in found.iter().enumerate() {
        assert_eq!(m.json, Some(count - 1 - i));
    }
    match_sidecars(&media_names, &json_names, &mut |_| None);
}

#[test]
fn edited_copies() {
    for word in ["edited", "bearbeitet", "editada", "modifié", "szerkesztve", "編集済み", "изменено", "đã chỉnh sửa"] {
        let edited = format!("IMG_1-{word}.jpg");
        let media = ["IMG_1.jpg", &edited];
        let json = "IMG_1.jpg.supplemental-metadata.json";
        assert_eq!(pairs(&media, &[(json, "IMG_1.jpg")]), [json, json], "{word}");
        assert_eq!(edits(&media, &[json]), [None, Some(0)]);
        assert_eq!(pairs(&media[1..], &[(json, "IMG_1.jpg")]), [json], "without the original");
        assert_eq!(edits(&media[1..], &[json]), [None]);
        let own = format!("IMG_1-{word}.jpg.json");
        assert_eq!(pairs(&media, &[(json, ""), (&own, "")]), [json, &own]);
        assert_eq!(edits(&media, &[json, &own]), [None, None]);
    }
    let json = [("IMG_1.jpg.json", ""), ("IMG_1.jpg(1).json", "")];
    let media = ["IMG_1.jpg", "IMG_1(1).jpg", "IMG_1-edited.jpg", "IMG_1-edited(1).jpg", "IMG_1(1)-edited.jpg"];
    assert_eq!(pairs(&media, &json), [json[0].0, json[1].0, json[0].0, json[1].0, json[1].0]);
    assert_eq!(edits(&media, &json.map(|j| j.0)), [None, None, Some(0), Some(1), Some(1)]);

    assert_eq!(pairs(&["IMG_1.HEIC", "IMG_1-edited.jpg"], &[("IMG_1.HEIC.json", "")]), ["IMG_1.HEIC.json"; 2]);
    assert_eq!(pairs(&["IMG_1-edited.jpg"], &[("IMG_1.HEIC.json", "")]), ["IMG_1.HEIC.json"]);
    assert_eq!(edits(&["a.jpg", "a-edited.jpg", "b.jpg", "b-side.jpg"], &[]), [None, Some(0), None, None]);
    assert_eq!(pairs(&["IMG-2.jpg"], &[("IMG.jpg.json", "")]), ["-"]);
}

#[test]
fn edited_copies_of_long_names() {
    let original = "Screenshot_20230101-101112_Some very long name.jpg";
    let json = format!("{}.json", &original[..46]);
    for edited in [
        "Screenshot_20230101-101112_Some very long name-edited.jpg",
        "Screenshot_20230101-101112_Some very long name-edi.jpg",
        "Screenshot_20230101-101112_Some very long name-.jpg",
    ] {
        assert_eq!(pairs(&[original, edited], &[(&json, original)]), [&*json, &*json], "{edited}");
        assert_eq!(pairs(&[original, edited], &[(&json, "")]), [&*json, &*json], "{edited}");
        assert_eq!(pairs(&[edited], &[(&json, original)]), [&*json], "{edited}");
    }
}

#[test]
fn clips_share_the_sidecar_of_their_picture() {
    let json = [("IMG_1.HEIC.supplemental-metadata.json", ""), ("PXL_2.MP.jpg.json", "")];
    let media = ["IMG_1.HEIC", "IMG_1.MP4", "PXL_2.MP.jpg", "PXL_2.MP"];
    assert_eq!(pairs(&media, &json), [json[0].0, json[0].0, json[1].0, json[1].0]);
    assert_eq!(pairs(&["IMG_1.MP4", "PXL_2.MP"], &json), [json[0].0, json[1].0]);
    let own = [("IMG_1.HEIC.json", ""), ("IMG_1.MP4.json", "")];
    assert_eq!(pairs(&["IMG_1.HEIC", "IMG_1.MP4"], &own), [own[0].0, own[1].0]);
    // A converted picture takes the sidecar of the other type, unless it is in use.
    assert_eq!(pairs(&["IMG_1.jpg"], &[("IMG_1.HEIC.json", "")]), ["IMG_1.HEIC.json"]);
    assert_eq!(pairs(&["IMG_1.HEIC", "IMG_1.jpg"], &[("IMG_1.HEIC.json", "")]), ["IMG_1.HEIC.json", "-"]);
}

#[test]
fn names_that_differ_in_case() {
    let json = [("IMG.jpg.json", ""), ("IMG.JPG.json", "")];
    assert_eq!(pairs(&["IMG.JPG", "IMG.jpg"], &json), ["IMG.JPG.json", "IMG.jpg.json"]);
    assert_eq!(pairs(&["IMG.JPG", "IMG.jpg"], &json[..1]), ["-", "IMG.jpg.json"]);
}

/// Looking at the related names only must give the same answer as looking at the whole folder.
#[test]
fn related_names_decide() {
    let long = "Screenshot_20230101-101112_Some long name of";
    let stems = ["IMG", "IMG_1", "IMG-1", "a-b", "a", "PXL.MP", long];
    let middles = ["", "", "-edited", "-bearb", "x", " y", "-", " an app that ends", " an app"];
    let numbers = ["", "", "", "(1)", "(2)", " (2)"];
    let exts = [".jpg", ".jpg", ".HEIC", ".MP4", ".MP", ".JPG", ""];
    let supplements = ["", ".supplemental-metadata", ".suppl", ".s", "."];
    let mut random = Random(7);
    for _ in 0..4000 {
        let name = |random: &mut Random| {
            let mut pick = |list: &[&'static str]| list[random.below(list.len())];
            format!("{}{}{}{}", pick(&stems), pick(&middles), pick(&numbers), pick(&exts))
        };
        let mut media: Vec<_> = (0..1 + random.below(6)).map(|_| name(&mut random)).collect();
        media.sort();
        media.dedup();
        let mut json: Vec<_> = (0..1 + random.below(6))
            .map(|_| {
                let title = name(&mut random);
                let mut body = format!("{title}{}", supplements[random.below(supplements.len())]);
                body.truncate(46);
                let body = format!("{body}{}.json", numbers[random.below(numbers.len())]);
                (body, if random.below(3) == 0 { String::new() } else { title })
            })
            .collect();
        json.sort();
        json.dedup_by(|a, b| a.0 == b.0);

        let run = |media: &[&str], json: &[&(String, String)]| -> Vec<Match> {
            let names: Vec<_> = json.iter().map(|j| j.0.as_str()).collect();
            match_sidecars(media, &names, &mut |i| Some(json[i].1.clone()).filter(|t| !t.is_empty()))
        };
        let all: Vec<_> = media.iter().map(String::as_str).collect();
        let whole = run(&all, &json.iter().collect::<Vec<_>>());
        for (i, name) in all.iter().enumerate() {
            let kin = Kin::of(&name.to_lowercase());
            let near: Vec<_> = all.iter().copied().filter(|n| kin.includes(&n.to_lowercase())).collect();
            let near_json: Vec<_> = json.iter().filter(|j| kin.includes(&j.0.to_lowercase())).collect();
            let position = near.iter().position(|n| n == name).unwrap();
            let found = run(&near, &near_json)[position].json.map(|j| &near_json[j].0);
            assert_eq!(found, whole[i].json.map(|j| &json[j].0), "{name}\n{media:#?}\n{json:#?}");
        }
    }
}

#[test]
fn odd_names_do_no_harm() {
    let pieces = ["(", ")", "(1)", ".", "-", " ", "é", "İ", "📷", ".json", ".jpg", ".mp4", "\u{fffd}", "a", "ß", "/", "0"];
    let mut random = Random(3);
    for _ in 0..3000 {
        let mut names = || -> Vec<String> {
            let mut name = || (0..random.below(30)).map(|_| pieces[random.below(pieces.len())]).collect();
            (0..5).map(|_| name()).collect()
        };
        let (media, json, titles) = (names(), names(), names());
        let json: Vec<_> = json.into_iter().map(|j| j + ".json").collect();
        let media: Vec<_> = media.iter().map(String::as_str).collect();
        let json: Vec<_> = json.iter().map(String::as_str).collect();
        match_sidecars(&media, &json, &mut |i| Some(titles[i].clone()));
        for name in media {
            Kin::of(&name.to_lowercase());
        }
    }
}
