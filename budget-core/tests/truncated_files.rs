//! A budget file cut short, or left empty, must not pass as a healthy budget.

use budget_core::crypto::{xor_line, LineCipher, HEADER_BLOWFISH, HEADER_XOR};
use budget_core::{bgt, BudgetDb, Cal, Payment};
use std::fs;
use std::path::PathBuf;

const TODAY: i32 = 20261030;

#[test]
fn dated_options_retain_order_and_duplicate_balances_across_multiple_lines() {
    let text = concat!("v,2\n",
        ":,20260901=old,20260902=second,20260901#,20260901:7,20260901&1,20260902&2\n",
        ":,20260901=new,20260901;,20260901:9,20260901&-1,20260901&3\n",
        "## END-OF-DATA; line_no=4 ##");
    let loaded = bgt::load_str(text, TODAY, None).unwrap();
    let adjustments = loaded.adjustments.unwrap();
    assert_eq!(adjustments.note.len(), 2);
    assert_eq!(adjustments.note[0].note, "new");
    assert_eq!(adjustments.flag.len(), 1);
    assert_eq!(adjustments.flag[0].value, ';');
    assert_eq!(adjustments.opt.iter().map(|o| o.amount).collect::<Vec<_>>(), [7.0, 9.0]);
    assert_eq!(adjustments.hilighting.iter().map(|h| h.bg_color).collect::<Vec<_>>(), [2, 3]);
    let saved = bgt::save_str(&[], &adjustments, "", None).unwrap();
    let reopened = bgt::load_str(&saved, TODAY, None).unwrap().adjustments.unwrap();
    assert_eq!(adjustments, reopened);
}

#[test]
fn impossible_or_too_large_schedules_fail_before_allocating_a_calendar() {
    let view = Cal::from_int(TODAY);
    for line in [
        "-10,Invalid,20260229,1m,1,20261231,16,  \n".to_owned(),
        "-10,Old,10000101,1m,1,10000101,48,  \n".to_owned(),
        "-10,Dense,20260101,1d,3000000,20260101,48,  \n".repeat(3),
        "-0.01%999999999,Large loan,20260101,1d,1,20260101,64,  \n".to_owned(),
    ] {
        let loaded = bgt::load_str(&format!("v,2\n:\n=,\n{line}"), TODAY, None).unwrap();
        assert!(BudgetDb::try_from_loaded_with_today(loaded, &view, 12, true, TODAY).is_err());
    }
    let mut db = BudgetDb::new_with_today(&view, 12, false, TODAY);
    db.add(Payment::new(TODAY));
    let old = (db.start_date, db.end_date, db.n_days());
    assert!(db.try_rebuild_db(&Cal::from_int(99990101), 0, true).is_err());
    assert_eq!((db.start_date, db.end_date, db.n_days()), old);
}

fn budget() -> String {
    let mut db = BudgetDb::new(&Cal::from_int(20261001), 12, false);
    for (name, amount) in [("Rent", -1100.0), ("Pay", 2500.0), ("Power", -90.0)] {
        let mut p = Payment::new(20261001);
        p.description = name.into();
        p.amount = amount;
        db.add(p);
    }
    db.to_text(None).unwrap()
}

fn test_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/truncated-file-tests").join(format!("{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn an_empty_file_or_one_with_no_data_is_refused() {
    for text in ["", "\n", "\r\n\r\n", "\u{feff}", "# just a comment\n", "#db*sea"] {
        let error = bgt::load_str(text, TODAY, None).unwrap_err();
        assert!(error.log.contains("empty"), "{text:?}: {}", error.log);
    }
}

#[test]
fn a_budget_the_app_wrote_with_no_payments_opens_as_complete() {
    let db = BudgetDb::new(&Cal::from_int(20261001), 12, false);
    for password in [None, Some("pw")] {
        let text = db.to_text(password).unwrap();
        let loaded = bgt::load_str(&text, TODAY, password).unwrap_or_else(|l| panic!("{}", l.log));
        assert!(loaded.payments.is_empty() && !loaded.missing_end_marker);
    }
}

#[test]
fn a_complete_budget_is_not_flagged() {
    assert!(!bgt::load_str(&budget(), TODAY, None).unwrap().missing_end_marker);
}

/// At every byte a cut either fails to parse or reports the missing marker, never a healthy budget.
#[test]
fn a_budget_cut_at_any_byte_never_reads_as_complete() {
    let full = budget();
    for cut in 0..full.len() {
        if let Ok(loaded) = bgt::load_str(&full[..cut], TODAY, None) {
            assert!(loaded.missing_end_marker, "cut at {cut}: {:?}", &full[..cut]);
        }
    }
}

#[test]
fn the_end_marker_cannot_hide_a_second_budget_or_trailing_payments() {
    let complete = budget();
    for tail in [" unexpected", "\n-20, Dinner, 20261215, 1m, 1, 20261215, 48,  ", "\n## END-OF-DATA; line_no=8 ##", "\nv,2\n:\n=,"] {
        assert!(bgt::load_str(&(complete.clone() + tail), TODAY, None).is_err(), "{tail}");
    }
    assert!(bgt::load_str("## END-OF-DATA; line_no=1 ##", TODAY, None).is_err());
    let loaded = bgt::load_str(&(complete + "\n# compatible trailing comment\n"), TODAY, None).unwrap();
    assert!(!loaded.missing_end_marker);
    assert_eq!(loaded.payments.len(), 3);
}

#[test]
fn badly_malformed_input_has_a_bounded_error_report() {
    let error = bgt::load_str(&"bad amount, test\n".repeat(10_000), TODAY, None).unwrap_err();
    assert!(error.log.contains("Too many file errors"));
    assert!(error.log.len() < 65536);
}

#[test]
fn a_line_count_that_disagrees_is_refused() {
    let full = budget();
    let without_rent: String = full.lines().filter(|l| !l.contains("Rent")).collect::<Vec<_>>().join("\n");
    let error = bgt::load_str(&without_rent, TODAY, None).unwrap_err();
    assert!(error.log.contains("mismatched number of read lines"), "{}", error.log);
}

/// An older file with no marker, like the original program's sample, still loads in full and is
/// only reported.
#[test]
fn an_older_file_without_the_marker_still_loads_everything() {
    let text = "v,2\n:\n=,\n-10.0, A, 20260101, 1m, 5, 20261201, 48,  \n";
    let loaded = bgt::load_str(text, TODAY, None).unwrap_or_else(|l| panic!("{}", l.log));
    assert_eq!(loaded.payments.len(), 1);
    assert!(loaded.missing_end_marker);
    assert_eq!(loaded.log, "done.\n1 entries loaded.\n", "the household import compares this text");
}

#[test]
fn old_encrypted_files_with_their_marker_load_unchanged() {
    let plain = budget();
    let lines: Vec<&str> = plain.lines().collect();
    // In these formats the header is line one, so the trailer counts one more.
    let (body, _) = lines.split_at(lines.len() - 1);
    let trailer = format!("## END-OF-DATA; line_no={} ##", lines.len() + 1);
    let all: Vec<&str> = body.iter().copied().chain([trailer.as_str()]).collect();
    let cipher = LineCipher::new("secret").unwrap();
    let blowfish = format!("{HEADER_BLOWFISH}\n{}", all.iter().map(|l| cipher.encrypt_line(l)).collect::<Vec<_>>().join("\n"));
    let xor = format!("{HEADER_XOR}\n{}", all.iter().map(|l| xor_line(l, "secret")).collect::<Vec<_>>().join("\n"));
    for text in [blowfish, xor] {
        let loaded = bgt::load_str(&text, TODAY, Some("secret")).unwrap_or_else(|l| panic!("{}", l.log));
        assert_eq!(loaded.payments.len(), 3);
        assert!(!loaded.missing_end_marker);
    }
}

#[test]
fn a_cut_sealed_file_is_refused() {
    let text = BudgetDb::new(&Cal::from_int(20261001), 12, false).to_text(Some("pw")).unwrap();
    assert!(bgt::load_str(&text[..text.len() / 2], TODAY, Some("pw")).is_err());
}

#[test]
fn backups_are_listed_newest_first_with_their_sizes_and_only_real_backups_count() {
    use std::time::{Duration, SystemTime};
    let dir = test_dir("listing");
    let path = dir.join("home.bgt");
    assert!(bgt::list_backups(&path).is_empty());
    fs::write(&path, b"v0").unwrap();
    for n in ["version one", "version two"] { bgt::save_file(&path, n).unwrap(); }
    // Made by hand, so listed; these look-alikes and a directory are not backups.
    fs::write(dir.join("home.bgt.bak.9"), b"my own copy").unwrap();
    for other in ["home.bgt.bak.old", "other.bgt.bak", "home.bgt.backup"] { fs::write(dir.join(other), b"x").unwrap(); }
    fs::create_dir(dir.join("home.bgt.bak.7")).unwrap();
    let set = |name: &str, ago: u64| fs::File::options().write(true).open(dir.join(name)).unwrap().set_modified(SystemTime::now() - Duration::from_secs(ago)).unwrap();
    set("home.bgt.bak", 300); set("home.bgt.bak.1", 200); set("home.bgt.bak.9", 100);
    let before = fs::read(&path).unwrap();

    let list = bgt::list_backups(&path);

    let names: Vec<_> = list.iter().map(|b| b.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["home.bgt.bak.9", "home.bgt.bak.1", "home.bgt.bak"]);
    assert_eq!(list.iter().map(|b| b.size).collect::<Vec<_>>(), [11, 11, 2]);
    assert!(list.iter().all(|b| b.modified.is_some()));
    assert_eq!(fs::read(&path).unwrap(), before);
    fs::remove_dir_all(dir).unwrap();
}
