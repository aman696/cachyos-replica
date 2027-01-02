use super::*;
use crate::json;

fn tree(s: &str) -> Vec<Item> {
    items(json::parse(s).unwrap().as_arr().unwrap())
}

/// Shortened from the real gnome-calculator.
const CALC: &str = r#"[
    {"index":0,"role":"application","name":"gnome-calculator"},
    {"index":1,"parent_index":0,"role":"window","name":"Calculator","actions":["win.close"],"states":["sensitive"]},
    {"index":4,"parent_index":1,"role":"text box","actions":["menu.popup"],"states":["read-only","sensitive"],"supports_editable_text":true,"text":{"character_count":0}},
    {"index":5,"parent_index":1,"role":"text box","actions":["text.clear"],"states":["editable","focused","sensitive"],"supports_editable_text":true,"text":{"content":"43"}},
    {"index":6,"parent_index":1,"role":"button","name":"C","description":"Clear Display","actions":["click"],"states":["sensitive"]},
    {"index":7,"parent_index":1,"role":"button","name":"3","actions":["click"],"states":["sensitive"]},
    {"index":8,"parent_index":1,"role":"button","name":"x","states":["sensitive"]},
    {"index":9,"parent_index":6,"role":"label","name":"C","text":{"content":"C"}},
    {"index":10,"parent_index":7,"role":"label","name":"3","text":{"content":"3"}},
    {"index":11,"parent_index":8,"role":"toggle button","name":"x","actions":["click"],"states":["sensitive"]},
    {"index":12,"parent_index":1,"role":"button","name":"\u200e( )","actions":["click"],"states":[]}]"#;

#[test]
fn the_list_is_short_and_has_no_numbers() {
    assert_eq!(
        listing(&tree(CALC), &View { find: "", ..View::default() }),
        "text box #1 (read-only): \"\"\ntext box #2 (focused): \"43\"\nbutton \"C\" (Clear Display)\nbutton \"3\"\ntoggle button \"x\"\nbutton \"( )\" (disabled)"
    );
    assert_eq!(listing(&tree(CALC), &View { find: "CLEAR", ..View::default() }), "button \"C\" (Clear Display)");
    assert!(listing(&tree(CALC), &View { find: "nope", ..View::default() }).contains("nothing") && listing(&[], &View { find: "", ..View::default() }).contains("no text"));
    let many: Vec<String> = (0..300).map(|i| format!(r#"{{"index":{},"role":"button","name":"b{}"}}"#, i, i)).collect();
    assert!(listing(&tree(&format!("[{}]", many.join(","))), &View { find: "", ..View::default() }).contains("50 more not shown"));
}

#[test]
fn elements_are_found_by_name_only() {
    let t = tree(CALC);
    for (target, index) in [("3", 7), ("\"3\"", 7), ("button \"3\"", 7), ("C", 6), ("c", 6), ("x", 11), ("( )", 12), ("Button \"c\"", 6), ("button \"C\" (Clear Display)", 6)] {
        assert_eq!(pick(&t, target, None, false).unwrap().index, index, "{}", target);
    }
    assert_eq!(pick(&t, "text box #2", None, true).unwrap().index, 5);
    // a number that is not a name is never taken for the place in the tree
    for wrong in ["7", "4", "Clear", "", "\"\""] {
        assert!(pick(&t, wrong, None, false).is_err(), "{}", wrong);
    }
    assert!(pick(&t, "4", None, false).unwrap_err().contains("There is: button \"C\", button \"3\""));
}

#[test]
fn the_same_name_twice_is_never_guessed() {
    let t = tree(r#"[{"index":1,"role":"panel","name":"Left"},{"index":2,"role":"panel","name":"Right"},
        {"index":3,"parent_index":1,"role":"button","name":"Close","actions":["click"]},
        {"index":4,"parent_index":2,"role":"button","name":"Close","actions":["click"]},
        {"index":5,"role":"label","name":"Close"}]"#);
    let e = pick(&t, "Close", None, false).unwrap_err();
    assert!(e.contains("1: button \"Close\" in \"Left\"") && e.contains("2: button \"Close\" in \"Right\"") && !e.contains("3:"), "{}", e);
    assert_eq!(pick(&t, "Close", Some(2), false).unwrap().index, 4);
    assert!(pick(&t, "Close", Some(0), false).is_err() && pick(&t, "Close", Some(3), false).is_err());
}

#[test]
fn the_words_of_a_web_page_are_one_line() {
    let word = |i: u32, w: &str| format!(r#"{{"index":{},"parent_index":2,"role":"section","actions":["clickAncestor"],"supports_editable_text":true,"text":{{"content":"{}"}}}}"#, i, w);
    let t = tree(&format!(
        r#"[{{"index":2,"role":"section","supports_editable_text":true,"text":{{"content":"\ufffc \ufffc"}}}},{},{},
        {{"index":5,"role":"entry","name":"type here","states":["editable","enabled"],"actions":["activate"]}},
        {{"index":6,"parent_index":5,"role":"section","text":{{"content":"Time left:"}}}}]"#,
        word(3, "check"), word(4, "farm")
    ));
    assert_eq!(listing(&t, &View { find: "", ..View::default() }), "text \"check farm\"\nentry \"type here\": \"\"\ntext \"Time left:\"");
    assert!(pick(&t, "type here", None, false).unwrap().editable && pick(&t, "check", None, false).is_err());
}

#[test]
fn changes_and_passwords() {
    let a = tree(CALC);
    let b = tree(&CALC.replace("\"43\"", "\"433\""));
    assert_eq!(changes(&a, &b).unwrap(), "New or changed in the window:\ntext box #2 (focused): \"433\"\nNo longer there:\ntext box #2 (focused): \"43\"");
    assert!(changes(&a, &a).is_none());
    let p = listing(&tree(r#"[{"index":1,"role":"password text","name":"Key","states":["editable"],"text":{"content":"hunter2"}}]"#), &View { find: "", ..View::default() });
    assert_eq!(p, "password text \"Key\" (content hidden)");
}

fn view(find: &str, interactive_only: bool, offset: usize) -> View<'_> {
    View { find, interactive_only, offset, short: false }
}

/// `n` elements of one role without a parent, named by `name`.
fn many(n: usize, role: &str, name: impl Fn(usize) -> String) -> Vec<Item> {
    let all: Vec<String> = (0..n).map(|i| format!(r#"{{"index":{},"role":"{}","name":"{}","states":["enabled"]}}"#, i, role, name(i))).collect();
    tree(&format!("[{}]", all.join(",")))
}

#[test]
fn a_large_window_is_read_in_pages() {
    let t = many(600, "button", |i| format!("b{}", i));
    let first = listing(&t, &view("", false, 0));
    assert!(first.starts_with("button \"b0\"\n") && first.contains("350 more not shown") && first.contains("offset = 250"), "{}", first);
    assert_eq!(first.lines().count(), LIST_MAX + 1);
    let second = listing(&t, &view("", false, 250));
    assert!(second.starts_with("button \"b250\"\n") && second.contains("100 more") && second.contains("offset = 500"));
    let last = listing(&t, &view("", false, 500));
    assert!(last.starts_with("button \"b500\"\n") && last.ends_with("button \"b599\"") && last.lines().count() == 100);
    for past in [600, usize::MAX] {
        assert!(listing(&t, &view("", false, past)).contains("past the end: there are only 600 lines"));
    }
    // the offset counts the lines that match, here b5, b50 to b59 and b500 to b599
    assert!(listing(&t, &view("B5", true, 1)).starts_with("button \"b50\"\n"));
    assert!(listing(&t, &view("B5", true, 111)).contains("only 111 lines"));
}

#[test]
fn only_what_can_be_used() {
    let t = tree(r#"[{"index":1,"role":"label","name":"Save your work"},{"index":2,"role":"button","name":"Save","actions":["click"],"states":["enabled"]},
        {"index":3,"role":"entry","states":["editable"]},{"index":4,"role":"document","name":"Save notes","states":["editable"]},
        {"index":5,"role":"text box","name":"Log","states":["read-only"]},{"index":6,"role":"section","text":{"content":"Save us"},"actions":["clickAncestor"]}]"#);
    assert_eq!(listing(&t, &view("", true, 0)), "button \"Save\"\nentry #1 (after \"Save\"): \"\"\ndocument \"Save notes\": \"\"\ntext box \"Log\" (read-only): \"\"");
    assert_eq!(listing(&t, &view("save", true, 1)), "entry #1 (after \"Save\"): \"\"\ndocument \"Save notes\": \"\"");
    assert_eq!(listing(&t, &view("save", false, 0)).lines().count(), 5);
    assert!(listing(&t, &view("save us", true, 0)).contains("without interactive_only"));
    assert!(listing(&t[..1], &view("", true, 0)).contains("without interactive_only"));
}

#[test]
fn the_action_for_a_click_is_never_another_one() {
    let primary = |role: &str, actions: &str| tree(&format!(r#"[{{"index":1,"role":"{}","name":"n","actions":{}}}]"#, role, actions))[0].primary.clone();
    for (role, actions, want) in [
        ("button", r#"["click"]"#, Some("click")),
        ("text box", r#"["clipboard.copy","selection.delete","menu.popup"]"#, None),
        ("text box", r#"["selection.delete","activate"]"#, Some("activate")),
        ("button", r#"["win.close"]"#, None),
        ("button", r#"["close","delete"]"#, None),
        ("link", r#"["clickAncestor","Jump"]"#, Some("Jump")),
        ("check box", r#"[{"name":"Toggle","description":"x"},{"name":"Press"}]"#, Some("Press")),
        ("menu item", r#"["ClickAncestor"]"#, Some("ClickAncestor")),
        ("Page Tab", r#"["clickAncestor"]"#, Some("clickAncestor")),
        ("section", r#"["clickAncestor"]"#, None),
        ("button", "[]", None),
        ("button", r#"[7,null,{"x":1}]"#, None),
    ] {
        assert_eq!(primary(role, actions).as_deref(), want, "{} {}", role, actions);
    }
}

#[test]
fn elements_made_to_be_clicked_need_no_action() {
    for role in CLICKABLE {
        for actions in [r#"["clickAncestor"]"#, "[]"] {
            let t = tree(&format!(r#"[{{"index":1,"role":"section","name":"Go"}},{{"index":2,"role":"{}","name":"Go","actions":{},"states":["enabled"]}}]"#, role, actions));
            assert_eq!(pick(&t, "Go", None, false).unwrap().index, 2, "{}", role);
            let off = if BOXES.contains(&role) { " (not checked)" } else { "" };
            assert_eq!(listing(&t, &view("", true, 0)), format!("{} \"Go\"{}", role, off));
        }
    }
    // the bullets of a page are text
    let t = tree(r#"[{"index":1,"role":"list"},{"index":2,"parent_index":1,"role":"list item","actions":["clickAncestor"],"text":{"content":"one"}},
        {"index":3,"parent_index":1,"role":"list item"},{"index":4,"parent_index":1,"role":"button"}]"#);
    assert_eq!(listing(&t, &view("", false, 0)), "text \"one\"\nbutton #1 (after \"one\") (disabled)");
}

#[test]
fn nested_elements_with_one_name_are_one_and_belong_together() {
    let pair = |outer: &str, inner: &str| tree(&format!(r#"[{{"index":1,"name":"Go",{}}},{{"index":2,"parent_index":1,"name":"Go",{}}}]"#, outer, inner));
    for (outer, inner, index, primary) in [
        // the inner one can really be clicked
        (r#""role":"list item""#, r#""role":"button","actions":["click"]"#, 2, Some("click")),
        (r#""role":"link","actions":["clickAncestor"]"#, r#""role":"section","actions":["press"]"#, 2, Some("press")),
        (r#""role":"section""#, r#""role":"link","actions":["clickAncestor"]"#, 2, Some("clickAncestor")),
        // the outer one is as good
        (r#""role":"link","actions":["jump"]"#, r#""role":"button","actions":["click"]"#, 1, Some("jump")),
        (r#""role":"button""#, r#""role":"label","actions":["clickAncestor"]"#, 1, None),
        (r#""role":"entry","states":["editable"],"actions":["activate"]"#, r#""role":"label""#, 1, Some("activate")),
    ] {
        let t = pair(outer, inner);
        assert_eq!((t.len(), t[0].index, t[0].primary.as_deref()), (1, index, primary), "{} {}", outer, inner);
    }
    // a field and a button with its name are two things
    let t = pair(r#""role":"entry","states":["editable"]"#, r#""role":"button","actions":["click"]"#);
    assert_eq!((pick(&t, "Go", None, true).unwrap().index, pick(&t, "Go", None, false).unwrap().index), (1, 2));
    let t = pair(r#""role":"combo box","actions":["open"]"#, r#""role":"entry","states":["editable"]"#);
    assert_eq!((pick(&t, "Go", None, true).unwrap().index, pick(&t, "Go", None, false).unwrap().index), (2, 1));
    // the state of the row stays visible
    let t = pair(r#""role":"list item","states":["enabled","selected"]"#, r#""role":"button","actions":["click"],"states":["enabled"]"#);
    assert_eq!(listing(&t, &View::default()), "button \"Go\" (selected)");
}

const FORM: &str = r#"[{"index":1,"role":"button","name":"Save","description":"Write to disk (all)","actions":["click"],"states":["enabled"]},
    {"index":2,"role":"button","name":"Save (2)","actions":["click"],"states":["enabled"]},
    {"index":3,"role":"button","name":"Open (As)","actions":["click"],"states":["enabled"]},
    {"index":4,"role":"button","name":"Open","actions":["click"],"states":["enabled"]},
    {"index":5,"role":"entry","name":"Notes","states":["editable","focused"],"text":{"content":"a (b): \"c\""}},
    {"index":6,"role":"entry","states":["editable"],"text":{"content":"x"}},
    {"index":7,"role":"slider","name":"Volume","actions":["press"],"states":["enabled"],"value":5},
    {"index":8,"role":"button","name":"Close","actions":["click"],"states":["enabled"]},
    {"index":9,"role":"button","name":"Close","actions":["click"],"states":["enabled"]}]"#;

#[test]
fn copied_lines_are_understood() {
    let t = tree(FORM);
    for (target, index) in [
        ("Save (2)", 2), ("button \"Save (2)\"", 2), ("Save (2) (focused)", 2), ("button \"Save (2)\" (pressed)", 2),
        ("Save", 1), ("Save (disabled)", 1), ("save (Focused, Write to disk (all))", 1), ("Save (Write to disk (all))", 1), ("button \"Save\" (something old)", 1), ("\"Save\" (pressed)", 1),
        ("Open (As)", 3), ("Open (As) (disabled)", 3), ("Open (disabled)", 4), ("OPEN (AS) (disabled)", 3),
        ("entry \"Notes\" (focused): \"old (text): \"x\" (y)\"", 5), ("entry \"Notes\": \"it: \"q\" (z)\"", 5), ("Notes: \"new\"", 5), ("Notes (focused): \"\"", 5),
        ("entry #1 (focused): \"other\"", 6), ("entry #1: \"\"", 6), ("slider \"Volume\" value 9", 7), ("slider \"Volume\" (focused) value 9", 7),
    ] {
        assert_eq!(pick(&t, target, None, false).map(|i| i.index), Ok(index), "{}", target);
    }
    let long = format!("entry \"Notes\" (focused): \"{}\"", "word ".repeat(300));
    assert_eq!(pick(&t, &long, None, true).unwrap().index, 5);
}

#[test]
fn a_copied_line_is_never_a_guess() {
    let t = tree(FORM);
    // the name of something that is not there, not a state of what is there
    for wrong in ["Save (3)", "Save (As)", "Open (2)", "Save ()", "Save (disabled, 3)", "Save: \"x\"", "Save value 3", "Save as", "8", "8 (focused)", "button 8", "button #8", "entry #12 (focused)", "(disabled)", ": \"x\""] {
        assert!(pick(&t, wrong, None, false).unwrap_err().contains("nothing was done"), "{}", wrong);
    }
    let e = pick(&t, "button \"Close\" (disabled)", None, false).unwrap_err();
    assert!(e.contains("Call again with nth") && e.contains("2: button \"Close\""), "{}", e);
    assert_eq!(pick(&t, "button \"Close\" (disabled)", Some(2), false).unwrap().index, 9);
}

#[test]
fn equal_rows_are_counted() {
    let rows = |n: usize| many(n, "button", |_| "Remove".into());
    assert_eq!(changes(&rows(2), &rows(3)).unwrap(), "New or changed in the window:\nbutton \"Remove\" (1 more, now 3)");
    assert_eq!(changes(&rows(3), &rows(1)).unwrap(), "No longer there:\nbutton \"Remove\" (2 fewer, now 1)");
    assert_eq!(changes(&rows(0), &rows(2)).unwrap(), "New or changed in the window:\nbutton \"Remove\" (2 times)");
    assert_eq!(changes(&rows(1), &rows(0)).unwrap(), "No longer there:\nbutton \"Remove\"");
    assert!(changes(&rows(3), &rows(3)).is_none());
    // in the order of the window, and capped
    let new = changes(&[], &many(30, "button", |i| format!("b{}", 30 - i))).unwrap();
    assert!(new.contains("\nbutton \"b30\"\nbutton \"b29\"\n") && new.ends_with("button \"b11\"\n[... 10 more ...]"), "{}", new);
    assert!(changes(&many(30, "button", |i| format!("b{}", i)), &[]).unwrap().ends_with("[... 22 more ...]"));
}

#[test]
fn waiting_finds_whole_lines() {
    let t = tree(CALC);
    assert_eq!(matching(&t, " clear "), ["button \"C\" (Clear Display)"]);
    assert_eq!(matching(&t, "BUTTON").len(), 4);
    assert!(matching(&t, "nope").is_empty() && matching(&t, " ").is_empty());
}

#[test]
fn passwords_are_in_no_answer() {
    let form = |pw: &str| {
        tree(&format!(
            r#"[{{"index":1,"role":"Password Text","name":"Key","states":["editable"],"value":"{0}","text":{{"content":"{0}"}}}},
            {{"index":2,"parent_index":1,"role":"section","text":{{"content":"{0}"}}}},{{"index":3,"parent_index":2,"role":"static","name":"{0}","actions":["clickAncestor"]}},
            {{"index":4,"parent_index":1,"role":"text box","states":["editable"],"text":{{"content":"{0}"}}}},
            {{"index":5,"parent_index":1,"role":"button","name":"Show","actions":["press"],"states":["enabled"]}}]"#,
            pw
        ))
    };
    let (a, b) = (form("hunter2"), form("swordfish"));
    assert_eq!(listing(&a, &View::default()), "Password Text \"Key\" (content hidden)\ntext box #1 (after \"Key\") (content hidden)\nbutton \"Show\"");
    assert!(matching(&a, "hunter2").is_empty() && changes(&a, &b).is_none());
    assert!(!changes(&[], &a).unwrap().contains("hunter2") && !pick(&a, "hunter2", None, true).unwrap_err().contains("text \""));
}

#[test]
fn six_thousand_elements_are_quick() {
    let page = |from: usize| {
        let all: Vec<String> = (0..6000)
            .map(|i| format!(r#"{{"index":{},"parent_index":{},"role":"{}","name":"row {}","actions":["clickAncestor"],"states":["enabled"]}}"#, i + 1, i / 2, if i % 2 == 0 { "link" } else { "section" }, i + from))
            .collect();
        json::parse(&format!("[{}]", all.join(","))).unwrap()
    };
    let (a, b) = (page(0), page(6000));
    let start = std::time::Instant::now();
    let (a, b) = (items(a.as_arr().unwrap()), items(b.as_arr().unwrap()));
    assert!(a.len() == 6000 && changes(&a, &b).is_some() && changes(&a, &a).is_none());
    assert!(pick(&a, "row 5998 (focused)", None, false).is_ok() && pick(&a, "nowhere", None, false).is_err());
    assert!(listing(&a, &view("row", true, 100)).contains("2650 more") && matching(&a, "row 59").len() == 111);
    let took = start.elapsed();
    println!("took {:?}", took);
    assert!(took < std::time::Duration::from_secs(5), "{:?}", took);
}

/// Two groups with the same buttons and fields, and a caption.
const TWINS: &str = r#"[{"index":1,"role":"panel","name":"Left"},{"index":2,"role":"panel","name":"Right"},{"index":3,"role":"label","name":"Close"},
    {"index":4,"parent_index":1,"role":"button","name":"Close","description":"Delete the file","actions":["click"],"states":["enabled"]},
    {"index":5,"parent_index":2,"role":"button","name":"Close","actions":["click"],"states":["enabled","pressed"]},
    {"index":6,"role":"button","name":"Close","actions":["click"],"states":["enabled"]},
    {"index":7,"role":"link","name":"Close","actions":["jump"],"states":["enabled"]},
    {"index":8,"parent_index":1,"role":"entry","name":"Text","states":["editable"],"text":{"content":"a"}},
    {"index":9,"parent_index":2,"role":"entry","name":"Text","states":["editable","focused"],"text":{"content":"b\" in \"Left\" [1/2]"}},
    {"index":10,"role":"button","name":"Alone","actions":["click"],"states":["enabled"]}]"#;

fn picked(items: &[Item], target: &str, edit: bool) -> Option<u64> {
    pick(items, target, None, edit).ok().map(|i| i.index)
}

/// Every line of the list with a count leads back to its own element, and the count is the `nth` of its title.
fn counts_are_right(t: &[Item]) {
    for i in t {
        let line = format!("{}{}", i.line(), mark(t, i));
        if let Some((k, _)) = count(t, i) {
            assert_eq!(pick(t, &i.title(), Some(k as u64), i.editable).unwrap().index, i.index, "{}", line);
            assert!(pick(t, &i.title(), None, i.editable).is_err(), "{}", line);
            assert_eq!(picked(t, &line, i.editable), Some(i.index), "{}", line);
            assert_eq!(picked(t, &format!("{}{}", i.title(), mark(t, i)), i.editable), Some(i.index), "{}", line);
        } else if i.acts || i.editable {
            assert_eq!(picked(t, &i.title(), i.editable), Some(i.index), "{}", line);
        }
    }
}

#[test]
fn elements_with_one_title_are_counted_in_the_list() {
    let t = tree(TWINS);
    let all = "button \"Close\" (Delete the file) in \"Left\" [1/3]\nentry \"Text\": \"a\" in \"Left\" [1/2]\nbutton \"Close\" (pressed) in \"Right\" [2/3]\n\
        entry \"Text\" (focused): \"b\" in \"Left\" [1/2]\" in \"Right\" [2/2]\nlabel \"Close\"\nbutton \"Close\" [3/3]\nlink \"Close\"\nbutton \"Alone\"";
    assert_eq!(listing(&t, &View::default()).replace("panel \"Left\"\n", "").replace("panel \"Right\"\n", ""), all);
    counts_are_right(&t);
    // counted over the whole window, whatever part of it is shown, and not searched
    assert_eq!(listing(&t, &view("pressed", true, 0)), "button \"Close\" (pressed) in \"Right\" [2/3]");
    assert_eq!(listing(&t, &view("close", true, 2)), "button \"Close\" [3/3]\nlink \"Close\"");
    assert!(listing(&t, &view("/3]", false, 0)).contains("nothing in this window"));
    let rows = many(600, "button", |_| "Remove".into());
    assert!(listing(&rows, &view("", false, 500)).starts_with("button \"Remove\" [501/600]\n"));
    // a changed count is no change of the line
    assert_eq!(changes(&t[..4], &t).unwrap().matches('/').count(), 1, "only the one in the text of the field");
    assert!(matching(&t, "/3]").is_empty() && !is_echo(&t[7], "2/2"));
}

#[test]
fn the_count_fits_the_action_for_the_element() {
    // to write in, to write in and click, only to click: the second one is number 2 for both, the third is not a field
    let t = tree(r#"[{"index":1,"role":"entry","name":"Go","states":["editable"]},{"index":2,"role":"entry","name":"Go","states":["editable"],"actions":["activate"]},
        {"index":3,"role":"entry","name":"Go","states":["read-only"],"actions":["activate"]},{"index":4,"role":"entry","name":"Go","states":["read-only"]},
        {"index":5,"role":"button","name":"Go","actions":["click"]}]"#);
    assert_eq!(t.iter().map(|i| count(&t, i)).collect::<Vec<_>>(), [Some((1, 2)), Some((2, 2)), Some((2, 2)), None, None]);
    assert_eq!(picked(&t, "entry \"Go\" [2/2]", true), Some(2));
    // for a click two lines look the same
    let e = pick(&t, "entry \"Go\" [2/2]", None, false).unwrap_err();
    assert!(e.contains("nothing was done") && e.contains("without [2/2]"), "{}", e);
    // to scroll in a field that cannot be clicked
    assert_eq!(picked(&tree(TWINS), "entry \"Text\" in \"Right\" [2/2]", false), Some(9));
}

#[test]
fn a_count_that_is_not_true_any_more_is_an_error() {
    let t = tree(TWINS);
    for (target, index) in [("button \"Close\" [2/3]", 5), ("BUTTON \"close\" IN \"right\" [2/3]", 5), ("Close in \"Left\" [1/3]", 4), ("\"Close\" [3/3]", 6), ("button \"Close\" (disabled) in \"Right\" [2/3]", 5), ("Text [1/2]", 8)] {
        assert_eq!(picked(&t, target, false), Some(index), "{}", target);
        assert_eq!(pick(&t, target, Some(9), false).map(|i| i.index).unwrap_err().matches("nothing was done").count(), 1, "{}", target);
    }
    assert_eq!(pick(&t, "button \"Close\" [2/3]", Some(2), false).unwrap().index, 5);
    // one more or less, another place, or no such thing at all
    for wrong in [
        "button \"Close\" [1/2]", "button \"Close\" in \"Left\" [1/4]", "button \"Close\" in \"Left\" [2/3]", "button \"Close\" in \"Top\" [1/3]", "button \"Close\" [0/3]", "button \"Close\" [4/3]",
        "button \"Close\" [+1/3]", "button \"Close\" [01/3]", "Alone [1/1]", "button \"Alone\" [1/2]", "link \"Close\" [1/3]", "entry \"Text\": \"a\" in \"Top\" [1/2]", "Gone [1/2]", "[1/3]", " [1/3]",
    ] {
        let e = pick(&t, wrong, None, false).map(|i| i.index).unwrap_err();
        assert!(e.contains("nothing was done"), "{}: {}", wrong, e);
    }
    let e = pick(&t, "button \"Close\" [1/2]", None, false).unwrap_err();
    assert!(e.contains("is [1/2] now") && e.contains("button \"Close\" in \"Right\" [2/3]"), "{}", e);
    // a value in the line hides no wrong place
    let t = tree(r#"[{"index":1,"role":"slider","name":"V","actions":["press"],"value":5},{"index":2,"role":"panel","name":"L"},{"index":3,"parent_index":2,"role":"slider","name":"V","actions":["press"],"value":6}]"#);
    counts_are_right(&t);
    assert_eq!((picked(&t, "slider \"V\" value 1 in \"L\" [2/2]", false), picked(&t[..1], "slider \"V\" value 5 in \"L\" [2/2]", false)), (Some(3), None));
}

#[test]
fn a_name_that_looks_like_a_count_misleads_nobody() {
    let button = |i: u32, name: &str| format!(r#"{{"index":{},"role":"button","name":{},"actions":["click"],"states":["enabled"]}}"#, i, Val::Str(name.into()).to_json());
    let page = |names: &[&str]| tree(&format!("[{}]", names.iter().zip(1..).map(|(n, i)| button(i, n)).collect::<Vec<_>>().join(",")));
    // the real full name wins
    let t = page(&["Save", "Save", "Save [2/2]", "Step [1/2]"]);
    counts_are_right(&t);
    for (target, index) in [("Save [2/2]", 3), ("save [2/2]", 3), ("button \"Save [2/2]\"", 3), ("button \"Save\" [2/2]", 2), ("Save [1/2]", 1), ("Step [1/2]", 4), ("button \"Step [1/2]\" (focused)", 4)] {
        assert_eq!(picked(&t, target, false), Some(index), "{}", target);
    }
    assert_eq!(picked(&page(&["Save", "Save [2/2]"]), "button \"Save\" [2/2]", false), None);
    // several with such a name are counted themselves
    let t = page(&["Step [1/2]", "Step [1/2]", "Step"]);
    counts_are_right(&t);
    assert_eq!(picked(&t, "Step [1/2] [2/2]", false), Some(2));
    assert_eq!(pick(&t, "Step [1/2]", Some(2), false).unwrap().index, 2);
    // named like the line of another element: either could be meant, so neither is taken, and both have a title
    for bad in ["button \"Pay\" [2/2]", "BUTTON \"pay\" [2/2]"] {
        let t = page(&["Pay", "Pay", bad]);
        let e = pick(&t, "button \"Pay\" [2/2]", None, false).unwrap_err();
        assert!(e.contains("nothing was done") && e.contains("the line of another"), "{}", e);
        assert_eq!((picked(&t, &t[2].title(), false), pick(&t, "button \"Pay\"", Some(2), false).unwrap().index), (Some(3), 2));
    }
    // named like the title of another one: counted, as pick finds both
    let t = page(&["Pay", "button \"Pay\"", "button \"Pay\" [1/2]\" in \"x"]);
    counts_are_right(&t);
    assert_eq!(count(&t, &t[0]), Some((1, 2)));
}

/// Icons with only a tooltip.
const ICONS: &str = r#"[{"index":1,"role":"button","description":"Bold","actions":["click"],"states":["enabled"]},
    {"index":2,"role":"button","description":"Delete forever","actions":["click"],"states":["enabled"]},
    {"index":3,"role":"button","description":"Align","actions":["click"],"states":["enabled"]},{"index":4,"role":"button","description":"align","actions":["click"],"states":["enabled"]},
    {"index":5,"role":"button","description":"Link","actions":["click"],"states":["enabled"]},{"index":6,"role":"button","description":"Link","actions":["click"],"states":["enabled"]},
    {"index":7,"role":"button","name":"Italic","description":"Slanted","actions":["click"],"states":["enabled"]},
    {"index":8,"role":"button","description":"Italic","actions":["click"],"states":["enabled"]},
    {"index":9,"role":"entry","description":"Bold","states":["editable"]},{"index":10,"role":"button","actions":["click"],"states":["enabled"]}]"#;

#[test]
fn an_icon_is_found_by_its_tooltip() {
    let t = tree(ICONS);
    for (target, index) in [("Bold", 1), ("bold", 1), ("\"Bold\"", 1), ("delete Forever", 2), ("Align", 3), ("align", 4), ("Italic", 7), ("button #2 (Delete forever)", 2), ("button #1 (focused, Bold)", 1), ("button #8", 10)] {
        assert_eq!(picked(&t, target, false), Some(index), "{}", target);
    }
    assert_eq!(picked(&t, "Bold", true), Some(9));
    // two are never guessed, and a part of a tooltip or that of an element with a name is none
    let e = pick(&t, "Link", None, false).unwrap_err();
    assert!(e.contains("Call again with nth") && e.contains("1: button #5") && e.contains("2: button #6"), "{}", e);
    assert_eq!(pick(&t, "Link", Some(2), false).unwrap().index, 6);
    assert!(picked(&t, "ALIGN", false).is_none() && picked(&t, "Delete", false).is_none() && picked(&t, "Slanted", false).is_none());
}

#[test]
fn a_miss_names_the_closest_elements() {
    let t = tree(ICONS);
    let e = pick(&t, "Delete", None, false).unwrap_err();
    assert!(e.starts_with("nothing in the window is named Delete, so nothing was done. Closest: button #2 (Delete forever). In total 9 can be clicked") && e.contains("get_app_state with find"), "{}", e);
    // fields for writing, also if a button is closer
    let e = pick(&t, "Delete", None, true).unwrap_err();
    assert!(e.contains("There is: entry #1 (Bold). In total 1 can be written in"), "{}", e);
    let names = ["Open file", "Settings", "Save as", "Save", "Savings", "Exit", "Save", "Help", "Saved games"];
    let t = many(names.len(), "button", |i| names[i].into());
    let closest = |target: &str| {
        let e = pick(&t, target, None, false).unwrap_err();
        assert!(e.contains("nothing was done"), "{}", e);
        e.split_once("Closest: ").map(|c| c.1.split(". In total").next().unwrap().to_string())
    };
    // the equal ones can be used as they are named here
    let near = closest("button \"Save file\"").unwrap();
    assert!(near.contains("button \"Save\" [1/2], button \"Save\" [2/2]") && near.contains("\"Open file\"") && near.matches("button ").count() == 5, "{}", near);
    assert_eq!(closest("Setings").as_deref(), Some("button \"Settings\""));
    assert_eq!(closest("Exitt").as_deref(), Some("button \"Exit\""));
    // nothing is close: the first ones, and never more than five
    let e = pick(&t, "Zoom", None, false).unwrap_err();
    assert!(e.contains("There is: button \"Open file\", button \"Settings\"") && e.matches("button ").count() == 5 && e.contains("In total 9"), "{}", e);
    assert!(pick(&[], "Zoom", None, false).unwrap_err().contains("There is: nothing usable"));
    let long = many(3, "button", |_| "word ".repeat(100));
    assert!(pick(&long, "word", None, false).unwrap_err().len() < 800);
}

#[test]
fn equal_elements_are_quick_too() {
    let t = many(6000, "button", |_| "Remove".into());
    let start = std::time::Instant::now();
    assert!(listing(&t, &View::default()).contains("[250/6000]"));
    assert_eq!(picked(&t, "button \"Remove\" [5999/6000]", false), Some(5998));
    assert!(pick(&t, "Remov", None, false).unwrap_err().contains("[5/6000]"));
    println!("took {:?}", start.elapsed());
    assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
}

/// A slider of a web page often has neither a name nor an action; left out, Qwen pressed "Submit" without moving it.
#[test]
fn a_slider_without_a_name_and_a_field_for_several_lines_are_shown() {
    let tree = json::parse(r#"[{"index":1,"role":"slider","value":0,"states":["sensitive"]},{"index":2,"role":"slider","states":["sensitive"]},
        {"index":3,"role":"entry","states":["editable","multi-line","sensitive"]},{"index":4,"role":"entry","states":["editable","sensitive"]},
        {"index":5,"role":"scroll bar","value":3,"states":["sensitive"]}]"#).unwrap();
    let list = items(tree.as_arr().unwrap());
    let lines: Vec<String> = list.iter().map(Item::line).collect();
    assert_eq!(lines, ["slider #1 value 0", "entry #1 (several lines): \"\"", "entry #2: \"\""]);
    assert_eq!(pick(&list, "slider #1", None, true).unwrap().index, 1);
}

/// Tabs of many web pages: the outer element has an action that does nothing, only the link in it switches.
#[test]
fn a_click_on_a_tab_goes_to_the_link_in_it() {
    let t = tree(r#"[{"index":1,"role":"page tab","name":"Tab 3","actions":["switch"],"states":["selected","sensitive"]},
        {"index":2,"parent_index":1,"role":"link","name":"Tab 3","actions":["jump"],"states":["sensitive"]},
        {"index":3,"role":"button","name":"Go","actions":["press"],"states":["sensitive"]},
        {"index":4,"parent_index":3,"role":"link","name":"Go","actions":["jump"],"states":["sensitive"]}]"#);
    assert_eq!(t.iter().map(Item::line).collect::<Vec<_>>(), ["page tab \"Tab 3\" (selected)", "button \"Go\""]);
    let tab = pick(&t, "Tab 3", None, true).unwrap();
    assert_eq!((tab.index, tab.primary.as_deref()), (2, Some("jump")));
    assert_eq!(pick(&t, "Go", None, true).unwrap().index, 3);
}

/// Shortened from Firefox: a click on the label works, but whether the box is on stands only in the box.
#[test]
fn a_box_in_its_label_shows_whether_it_is_on() {
    let form = |on: &str| {
        tree(&format!(r#"[{{"index":1,"role":"document web","name":"Settings"}},
            {{"index":2,"parent_index":1,"role":"label","name":"Trace","actions":["click"],"states":["enabled","sensitive"],"text":{{"content":"\ufffc Trace"}}}},
            {{"index":3,"parent_index":2,"role":"check box","name":"Trace","actions":["check"],"states":["enabled","sensitive","checkable"{}]}},
            {{"index":4,"parent_index":1,"role":"radio button","name":"Fast","actions":["select"],"states":["sensitive","indeterminate"]}}]"#, on))
    };
    let (off, on) = (form(""), form(r#","checked""#));
    assert_eq!(off.iter().map(Item::line).collect::<Vec<_>>()[1..], ["check box \"Trace\" (not checked)", "radio button \"Fast\""]);
    for name in ["Trace", "check box \"Trace\"", "check box \"Trace\" (not checked)", "Trace (checked)"] {
        assert_eq!(pick(&off, name, None, false).unwrap().index, 3, "{}", name);
    }
    assert_eq!(changes(&off, &on).unwrap(), "New or changed in the window:\ncheck box \"Trace\" (checked)\nNo longer there:\ncheck box \"Trace\" (not checked)");
}

#[test]
fn developer_tools_are_known_but_not_from_the_text_of_a_page() {
    let seen = |s: &str| tree(s).iter().any(Item::is_developer_tools);
    assert!(seen(r#"[{"index":1,"role":"internal frame","name":"Developer Tools","actions":["click"]}]"#) && seen(r#"[{"index":1,"role":"document web","name":"DevTools"}]"#));
    assert!(!seen(r#"[{"index":1,"role":"document web","name":"Docs"},{"index":2,"parent_index":1,"role":"link","name":"Developer Tools","actions":["jump"]}]"#));
}

/// The headings of a foldable list are tabs, also a paragraph with a button in it. A click on that tab folds the list; only
/// the button does what it says, and a click on it reaches the tab, too.
#[test]
fn a_click_on_a_tab_of_a_page_goes_to_the_button_in_it() {
    let pair = |page: &str, outer: &str, inner: &str| {
        tree(&format!(
            r#"[{{"index":1,"role":"{}","name":"Page"}},{{"index":2,"parent_index":1,"role":"{}","name":"Submit","actions":["click"],"states":["selected","sensitive"]}},
            {{"index":3,"parent_index":2,"role":"section"}},{{"index":4,"parent_index":3,"states":["sensitive"],{}}}]"#,
            page, outer, inner
        ))
    };
    let button = r#""role":"button","name":"Submit","actions":["press"]"#;
    for (page, outer, inner, index, primary) in [
        ("document web", "page tab", button, 4, "press"),
        ("document web", "list item", button, 4, "press"),
        ("document web", "page tab", r#""role":"static","actions":["click"],"text":{"content":"Submit"}"#, 4, "click"),
        // it says nothing about a click of its own, or it does something else than what is around it
        ("document web", "page tab", r#""role":"button","name":"Submit","actions":["clickAncestor"]"#, 2, "click"),
        ("document web", "tree item", r#""role":"toggle button","name":"Submit","actions":["press"]"#, 2, "click"),
        ("document web", "list item", r#""role":"check box","name":"Submit","actions":["check"]"#, 2, "click"),
        // in other programs a click on the inner one does not reach the outer one
        ("frame", "page tab", button, 2, "click"),
    ] {
        let t = pair(page, outer, inner);
        let found = pick(&t, "Submit", None, false).unwrap();
        assert_eq!((found.index, found.primary.as_deref()), (index, Some(primary)), "{} {} {}", page, outer, inner);
        assert_eq!(found.line(), format!("{} \"Submit\" (selected)", outer));
    }
}

/// Pages make links of plain text that listens for clicks: `<span onclick>` has a text and no name.
#[test]
fn a_clickable_text_is_called_what_it_says() {
    let one = |rest: &str| tree(&format!(r#"[{{"index":1,"role":"section","name":"Box"}},{{"index":2,"parent_index":1,"states":["sensitive"],{}}}]"#, rest));
    let t = one(r#""role":"static","actions":["click"],"text":{"content":" in. "}"#);
    assert_eq!(listing(&t, &view("in.", true, 0)), "static \"in.\"");
    for target in ["in.", "\"in.\"", "static \"in.\""] {
        assert_eq!(pick(&t, target, None, false).unwrap().index, 2, "{}", target);
    }
    // two of them are still never guessed
    let t = tree(r#"[{"index":1,"role":"static","actions":["click"],"text":{"content":"more"}},{"index":2,"role":"static","actions":["click"],"text":{"content":"more"}}]"#);
    assert!(pick(&t, "more", None, false).unwrap_err().contains("2 elements have this name"));
    assert_eq!(pick(&t, "more", Some(2), false).unwrap().index, 2);
    // a name must be all that stands there, and not a value
    let long = "word ".repeat(NAME_CAP / 5 + 1);
    for rest in [
        format!(r#""role":"static","actions":["click"],"text":{{"content":"{}"}}"#, long),
        r#""role":"static","actions":["click"],"text":{"content":"Pay \ufffc"}"#.into(),
        r#""role":"combo box","actions":["open"],"text":{"content":"Blue"}"#.into(),
        r#""role":"text box","actions":["activate"],"text":{"content":"Blue"}"#.into(),
        r#""role":"spin button","actions":["press"],"value":3,"text":{"content":"3"}"#.into(),
    ] {
        let t = one(&rest);
        assert!(t[1].title().ends_with(" #1"), "{}", t[1].line());
    }
    // plain text stays text, and a password stays hidden
    assert_eq!(one(r#""role":"static","actions":["clickAncestor"],"text":{"content":"in."}"#)[1].line(), "text \"in.\"");
    let t = tree(r#"[{"index":1,"role":"password text","name":"Password","states":["editable"]},{"index":2,"parent_index":1,"role":"button","actions":["press"],"states":["sensitive"],"text":{"content":"hunter2"}},
        {"index":3,"role":"password text","actions":["activate"],"text":{"content":"hunter2"}}]"#);
    assert!(!listing(&t, &view("", false, 0)).contains("hunter2"));
}

/// The program gives one level after the other. An icon without a name belongs to the text before it.
/// A slider that a page made itself (jQuery UI): a small piece that takes keys, and its value as text beside it.
#[test]
fn the_handle_of_a_home_made_slider_can_be_set() {
    let tree = json::parse(r#"[{"index":0,"role":"document web","name":"Task"},
        {"index":1,"parent_index":0,"role":"section","states":["focusable"],"child_count":0,"bounds":{"x":10,"y":10,"width":16,"height":16}},
        {"index":2,"parent_index":0,"role":"section","text":{"content":"7"},"bounds":{"x":10,"y":40,"width":100,"height":16}},
        {"index":3,"parent_index":0,"role":"section","states":["focusable"],"child_count":0,"bounds":{"x":10,"y":60,"width":600,"height":300}},
        {"index":4,"role":"section","states":["focusable"],"child_count":0,"bounds":{"x":1,"y":1,"width":16,"height":16}}]"#).unwrap();
    let t = items(tree.as_arr().unwrap());
    let handles: Vec<&Item> = t.iter().filter(|i| i.kind == Kind::Handle).collect();
    assert!(handles.len() == 1 && handles[0].index == 1, "a large area and one outside of a page are none: {:?}", handles);
    let list = listing(&t, &view("", true, 0));
    assert!(list.contains("handle #1") && list.contains("set_value with a number moves it"), "{}", list);
    assert!(listing(&t, &view("slider", false, 0)).contains("handle #1"), "a search for a slider finds it");
    assert_eq!(pick(&t, "handle #1", None, true).unwrap().index, 1);
    let value = t.iter().find(|i| i.index == 2).unwrap();
    assert!(value.is_beside(handles[0]) && !handles[0].is_beside(handles[0]));
}

#[test]
fn a_page_is_read_from_top_to_bottom() {
    let t = tree(r#"[{"index":1,"role":"section"},{"index":2,"parent_index":1,"role":"section","text":{"content":"Ann"}},{"index":3,"parent_index":1,"role":"section"},
        {"index":4,"parent_index":1,"role":"section","text":{"content":"Bob (x) \"y\" [1/2]"}},{"index":5,"parent_index":1,"role":"section"},
        {"index":6,"parent_index":3,"role":"button","actions":["press"],"states":["sensitive"]},{"index":7,"parent_index":3,"role":"button","actions":["press"],"states":["sensitive"]},
        {"index":8,"parent_index":5,"role":"button","actions":["press"],"states":["sensitive"]},{"index":9,"parent_index":9,"role":"label","name":"me"}]"#);
    let lines: Vec<String> = t.iter().map(Item::line).collect();
    assert_eq!(lines[..3], ["text \"Ann\"", "button #1 (after \"Ann\", 1 of 2)", "button #2 (after \"Ann\", 2 of 2)"]);
    assert!(lines[4].starts_with("button #3 (after \"Bob") && !lines[4].contains('[') && lines[4].matches('"').count() == 2, "{}", lines[4]);
    assert_eq!(pick(&t, "button #3", None, false).unwrap().index, 8);
    assert_eq!(pick(&t, &lines[2], None, false).unwrap().index, 7, "the whole line is good, too");
}

/// The list of recorded trees: KESTREL_TREES="a.json b.json"
#[test]
#[ignore = "prints recorded trees"]
fn print_recorded() {
    for f in std::env::var("KESTREL_TREES").unwrap().split_whitespace() {
        let raw = std::fs::read_to_string(f).unwrap();
        let items = items(json::parse(&raw).unwrap().as_arr().unwrap());
        println!("== {}\n{}", f, listing(&items, &view("", false, 0)));
    }
}
