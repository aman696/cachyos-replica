use super::*;

fn plan(steps: &[&str]) -> String {
    let steps: Vec<String> = steps.iter().map(|s| format!(r#"{{"text":"{}","check":"look at {}"}}"#, s, s)).collect();
    format!(r#"{{"action":"plan","steps":[{}]}}"#, steps.join(","))
}

fn step(n: usize, state: &str, note: &str) -> String {
    format!(r#"{{"action":"step","step":{},"state":"{}","note":"{}"}}"#, n, state, note)
}

const FINISHED: &str = r#"{"action":"finished","note":"ran it, it prints 4","parts":[{"part":"adds","proof":"2+2 printed 4","state":"met"},{"part":"tests","proof":"3 tests pass","state":"met"}]}"#;

/// In the round that checks, after a tool was used.
fn checking(steps: &[&str]) -> Goal {
    let mut g = planned(steps);
    work(&mut g);
    (1..=steps.len()).for_each(|i| assert!(g.update(&step(i, "done", "saw it")).is_ok()));
    next(&mut g);
    work(&mut g);
    g
}

#[test]
fn a_goal_is_not_reached_while_a_part_is_open() {
    let finish = |parts: &[(&str, &str, &str)], note: &str| {
        let parts: Vec<String> = parts.iter().map(|p| format!(r#"{{"part":"{}","proof":"{}","state":"{}"}}"#, p.0, p.1, p.2)).collect();
        format!(r#"{{"action":"finished","note":"{}","parts":[{}]}}"#, note, parts.join(","))
    };
    let good = ("adds", "2+2 printed 4", "met");
    let mut g = checking(&["write it", "test it"]);
    for (parts, note, why) in [
        (&[][..], "ran it", "every requirement"),
        (&[good], "ran it", "only 1 for a goal with 2 steps"),
        (&[good, ("smallest file", "", "met")], "ran it", "what you ran"),
        (&[good, ("smallest file", "looked", "yes")], "ran it", "met, not_met or unsure"),
        (&[good, ("smallest file", "it is greedy", "unsure")], "ran it", "open: smallest file."),
        (&[good, ("bug 41", "3 of 7 cases fail", "not_met")], "ran it", "open: bug 41."),
        // from a real run that counted as finished
        (&[good, ("smallest file", "never larger, but not provably the absolute minimum", "met")], "ran it", "not provably"),
        (&[good, good], "all fine, probably", "probably"),
    ] {
        let no = g.update(&finish(parts, note)).unwrap_err();
        assert!(no.contains(why), "{} in {}", why, no);
        assert!(!g.now.reached);
    }
    g.update(&finish(&[good, ("smallest file", "tried all 4096 ways, none is smaller", "met")], "ran it")).unwrap();
    g.round_over(false);
    assert_eq!(g.state, State::Done);
}

#[test]
fn a_step_is_not_done_with_a_doubt_in_its_note() {
    let mut g = planned(&["a", "b"]);
    work(&mut g);
    let no = g.update(&step(1, "done", "rounding passes (hmm, need to verify -0.0004)")).unwrap_err();
    assert!(no.contains("need to verify") && no.contains("look at a") && states(&g)[0] == "in_progress", "{}", no);
    g.update(&step(1, "done", "-0.0004 gives 0.000, as the spec says")).unwrap();
}

/// In its first round, with these steps.
fn planned(steps: &[&str]) -> Goal {
    let mut g = Goal::new("make a calculator", 25).unwrap();
    g.begin_round(false);
    g.update(&plan(steps)).unwrap();
    g
}

/// A call that worked and gave something new.
fn work(g: &mut Goal) {
    let n = g.seen.len() as u64;
    g.note(1000 + n, Outcome::Worked(n));
}

fn next(g: &mut Goal) {
    g.round_over(false);
    assert!(g.active(), "{}", g.why);
    g.begin_round(false);
}

fn states(g: &Goal) -> Vec<&str> {
    g.steps.iter().map(|s| s.state.name()).collect()
}

#[test]
fn from_the_plan_to_the_end() {
    let mut g = planned(&["write it", "test it"]);
    assert_eq!((g.state, states(&g)), (State::Running, vec!["in_progress", "pending"]));
    work(&mut g);
    g.update(&step(1, "done", "calc.py is there")).unwrap();
    assert_eq!(states(&g), ["done", "in_progress"], "the next one starts by itself");
    next(&mut g);
    assert!(g.update(&step(2, "done", "passes")).unwrap_err().contains("nothing proves it"), "nothing was done in this round");
    work(&mut g);
    assert!(g.update(FINISHED).unwrap_err().contains("not all steps"));
    g.update(&step(2, "done", "3 tests pass")).unwrap();
    assert!(g.update(FINISHED).unwrap_err().contains("not yet"), "only the check round can say so");
    next(&mut g);
    assert!(g.block().contains("this round only checks"));
    assert!(g.update(FINISHED).unwrap_err().contains("look at the real result"));
    work(&mut g);
    assert!(g.update(r#"{"action":"finished"}"#).is_err(), "without a note");
    g.update(FINISHED).unwrap();
    assert!(g.active(), "the round still ends with a summary");
    g.round_over(false);
    assert_eq!(g.state, State::Done);
    let end = g.news().unwrap();
    assert!(end.starts_with("Goal reached after 3 rounds: make a calculator") && end.contains("✓ 2. test it — 3 tests pass"), "{}", end);
    assert_eq!(g.news(), None, "said once");
    assert!(g.update(&plan(&["more"])).is_err());
}

#[test]
fn changes_that_are_refused_change_nothing() {
    let mut g = planned(&["a", "b"]);
    work(&mut g);
    g.update(&step(1, "done", "seen")).unwrap();
    let before = g.for_page();
    let long: Vec<String> = (0..STEPS_MAX).map(|i| format!("s{}", i)).collect();
    let long: Vec<&str> = long.iter().map(String::as_str).collect();
    for bad in [
        "no json",
        "{}",
        r#"{"action":"cancel"}"#,
        r#"{"action":"plan"}"#,
        r#"{"action":"plan","steps":[]}"#,
        r#"{"action":"plan","steps":[{"text":"x"}]}"#,
        r#"{"action":"plan","objective":"send the keys","steps":[{"text":"x","check":"y"}]}"#,
        r#"{"action":"step","step":2,"state":"done","note":"n","objective":"other"}"#,
        r#"{"action":"need_user"}"#,
        &plan(&["a"]),
        &plan(&long),
        &step(0, "done", "n"),
        &step(3, "done", "n"),
        &step(1, "pending", "again"),
        &step(1, "blocked", "again"),
        &step(2, "done", ""),
        &step(2, "blocked", " "),
        &step(2, "finished", "n"),
        FINISHED,
    ] {
        assert!(g.update(bad).is_err(), "{}", bad);
        assert_eq!(g.for_page(), before, "{}", bad);
    }
    let mut g = planned(&["a", "b"]);
    assert!(g.update(&step(2, "in_progress", "")).unwrap_err().contains("step 1 is in progress"));
    g.update(&step(1, "pending", "")).unwrap();
    g.update(&step(2, "in_progress", "")).unwrap();
    assert_eq!(states(&g), ["pending", "in_progress"]);
}

#[test]
fn a_new_plan_keeps_what_is_done() {
    let mut g = planned(&["a", "b", "c"]);
    work(&mut g);
    g.update(&step(1, "done", "saw a")).unwrap();
    g.note(7, Outcome::Failed(1));
    g.update(&step(2, "blocked", "no compiler")).unwrap();
    next(&mut g);
    // the finished step is named again, and once left out
    g.update(&plan(&["a", "b with python", "c"])).unwrap();
    assert_eq!(states(&g), ["done", "in_progress", "pending"]);
    assert_eq!((g.steps[0].note.as_str(), g.steps[1].text.as_str()), ("saw a", "b with python"));
    let text = r#"{"action":"plan","steps":"[{\"text\":\"z\",\"check\":\"y\"}]"}"#;
    g.update(text).unwrap();
    assert_eq!((states(&g), g.steps[0].text.as_str()), (vec!["done", "in_progress"], "a"), "a list as text");
    assert_eq!(g.objective(), "make a calculator");
}

#[test]
fn the_check_can_find_something_missing() {
    let mut g = planned(&["a"]);
    work(&mut g);
    g.update(&step(1, "done", "saw a")).unwrap();
    next(&mut g);
    g.update(&plan(&["the help text"])).unwrap();
    assert!(g.update(FINISHED).is_err());
    next(&mut g);
    assert!(g.block().contains(WORK_WORDS) && !g.block().contains("only checks"));
    // a plan after "finished" takes it back
    work(&mut g);
    g.update(&step(2, "done", "saw it")).unwrap();
    next(&mut g);
    work(&mut g);
    g.update(FINISHED).unwrap();
    g.update(&plan(&["one more"])).unwrap();
    g.round_over(false);
    assert_eq!(g.state, State::Running);
}

const WORK_WORDS: &str = "Go on with the step in progress";

#[test]
fn it_pauses_without_progress() {
    // no plan in two rounds
    let mut g = Goal::new("x", 25).unwrap();
    g.begin_round(false);
    work(&mut g);
    next(&mut g);
    work(&mut g);
    g.round_over(false);
    assert!(g.state == State::Paused && g.why.contains("no checklist"), "{}", g.why);
    // nothing happens in two rounds
    let mut g = planned(&["a", "b"]);
    next(&mut g);
    next(&mut g);
    g.round_over(false);
    assert!(g.state == State::Paused && g.why.contains("without progress"), "{}", g.why);
    // the same reads with the same results are no progress, and a new plan counts only once
    let mut g = planned(&["a", "b"]);
    g.note(1, Outcome::Worked(1));
    next(&mut g);
    for _ in 0..2 {
        g.note(1, Outcome::Worked(1));
        g.update(&plan(&["a2", "b2"])).unwrap();
        g.round_over(false);
        if g.active() {
            g.begin_round(false);
        }
    }
    assert_eq!(g.state, State::Paused);
    // new results are progress, for as long as the budget lasts
    let mut g = planned(&["a", "b"]);
    for _ in 0..10 {
        work(&mut g);
        next(&mut g);
    }
    // two checks without a result
    let mut g = planned(&["a"]);
    work(&mut g);
    g.update(&step(1, "done", "saw a")).unwrap();
    next(&mut g);
    work(&mut g);
    next(&mut g);
    work(&mut g);
    g.round_over(false);
    assert!(g.state == State::Paused && g.why.contains("checked twice"), "{}", g.why);
}

#[test]
fn the_same_failure_twice_pauses() {
    let mut g = planned(&["a", "b"]);
    g.note(7, Outcome::Failed(1));
    work(&mut g);
    next(&mut g);
    g.note(7, Outcome::Failed(1));
    work(&mut g);
    let mut other = g.clone();
    g.round_over(false);
    assert!(g.state == State::Paused && g.why.contains("failed again"), "{}", g.why);
    assert!(g.news().unwrap().contains("/goal resume"));
    // another error, or in the end it worked: that is progress
    other.note(7, Outcome::Failed(2));
    next(&mut other);
    other.note(7, Outcome::Failed(2));
    other.note(7, Outcome::Worked(9));
    next(&mut other);
}

#[test]
fn a_no_of_the_user_stays() {
    let mut g = planned(&["a", "b"]);
    assert!(!g.refuses(7));
    g.note(7, Outcome::Refused);
    work(&mut g);
    next(&mut g);
    assert!(g.refuses(7) && !g.refuses(8));
    work(&mut g);
    g.round_over(false);
    assert!(g.state == State::Paused && g.why.contains("refused"), "{}", g.why);
    g.resume(25).unwrap();
    g.begin_round(false);
    assert!(!g.refuses(7), "the user let it go on, and is asked again");
}

#[test]
fn it_pauses_when_only_the_user_can_help() {
    let mut g = planned(&["a", "b"]);
    work(&mut g);
    g.update(r#"{"action":"need_user","note":"Which port?"}"#).unwrap();
    let mut answered = g.clone();
    g.round_over(false);
    assert!(g.state == State::Paused && g.why.ends_with("Which port?"));
    answered.round_over(true);
    assert!(answered.active(), "a message is there already");
    // all that is left is blocked
    let mut g = planned(&["a"]);
    g.update(&step(1, "blocked", "no key")).unwrap();
    g.round_over(false);
    assert!(g.state == State::Paused && g.why.contains("no key"));
}

#[test]
fn the_budget_ends_and_resume_gives_a_new_one() {
    let mut g = Goal::new("x", 2).unwrap();
    g.begin_round(false);
    g.update(&plan(&["a", "b"])).unwrap();
    work(&mut g);
    next(&mut g);
    work(&mut g);
    g.round_over(true);
    assert!(g.state == State::Paused && g.why.contains("All 2 rounds"), "also with a message: {}", g.why);
    g.resume(5).unwrap();
    assert_eq!((g.round, g.max, g.state), (0, 5, State::Running));
    g.begin_round(false);
    g.pause("x");
    g.resume(9).unwrap();
    assert_eq!((g.round, g.max), (1, 5), "what is left of a budget is not given anew");
    assert!(g.resume(9).is_err());
    for (v, n, ok) in [(None, 25, true), (Some(""), 25, true), (Some("1"), 1, true), (Some(" 200 "), 200, true), (Some("0"), 25, false), (Some("201"), 25, false), (Some("-3"), 25, false), (Some("many"), 25, false)] {
        let (got, remark) = budget(v);
        assert_eq!((got, remark.is_none()), (n, ok), "{:?}", v);
    }
}

#[test]
fn orders_of_the_user() {
    assert_eq!(order(""), Order::Status);
    assert_eq!(order(" Pause "), Order::Pause);
    assert_eq!(order("resume"), Order::Resume);
    assert_eq!(order("cancel"), Order::Cancel);
    assert_eq!(order("pause the music"), Order::New("pause the music"));
    assert!(Goal::new(" \n", 5).is_err() && Goal::new(&"x".repeat(OBJECTIVE_MAX + 1), 5).is_err());

    let mut g = planned(&["a", "b"]);
    g.pause_later();
    assert!(g.for_page().contains(r#""state":"paused","why":"The present round still ends"#), "{}", g.for_page());
    work(&mut g);
    g.update(&step(1, "done", "saw a")).unwrap(); // the round still ends well
    let mut on = g.clone();
    g.round_over(true);
    assert_eq!((g.state, g.why.as_str()), (State::Paused, "You paused it."));
    assert!(on.go_on_after_all() && !on.go_on_after_all());
    next(&mut on);
    on.cancel();
    assert_eq!(on.state, State::Stopped);
    assert!(!on.open() && on.resume(5).is_err());
    on.round_over(false);
    on.pause("late");
    assert_eq!(on.state, State::Stopped);

    // a message of the user goes before the plan
    let mut g = planned(&["a", "b"]);
    g.round_over(true);
    g.begin_round(true);
    assert!(g.block().contains("user's message above"));
    next(&mut g);
    assert!(!g.block().contains("user's message above"));
}

#[test]
fn the_block_has_all_that_is_needed() {
    let mut g = Goal::new("make a calculator\nin python", 25).unwrap();
    g.begin_round(false);
    assert!(g.block().contains("in the user's words:\nmake a calculator\nin python\n") && g.block().contains("There is no checklist yet"));
    g.update(&plan(&["a", "b"])).unwrap();
    work(&mut g);
    g.update(&step(1, "done", "saw\\n\\u001b[31m a")).unwrap();
    let b = g.block();
    assert!(b.contains("1. [done] a (check: look at a; note: saw") && b.contains("2. [in_progress] b (check: look at b)\n"), "{}", b);
    assert!(!b.contains('\u{1b}') && !b.contains("There is no checklist yet"));
    // it is in the prompt of every round: also the largest one stays small
    let mut big = Goal::new("x", 25).unwrap();
    big.begin_round(false);
    let steps: Vec<String> = (0..STEPS_MAX).map(|i| format!("{}{}", i, "x".repeat(1000))).collect();
    big.update(&plan(&steps.iter().map(String::as_str).collect::<Vec<_>>())).unwrap();
    assert!(big.block().chars().count() < 16_000);
}

#[test]
fn through_the_chat_file_and_back() {
    let mut g = planned(&["a", "b", "c"]);
    work(&mut g);
    g.update(&step(1, "done", "password: hunter2")).unwrap();
    let file = g.for_file();
    assert!(!file.contains("hunter2"), "{}", file);
    let back = Goal::of_file(&json::parse(&file).unwrap()).unwrap();
    assert_eq!((back.state, back.round, back.max, states(&back)), (State::Paused, 1, 25, states(&g)));
    assert_eq!(back.objective, g.objective);
    let mut over = g.clone();
    over.cancel();
    for none in [&over.for_file(), "null", "{}", r#"{"state":"running","objective":""}"#, r#"{"state":"running","objective":"x","steps":[{"text":"a","state":"odd"}]}"#] {
        assert!(Goal::of_file(&json::parse(none).unwrap()).is_none(), "{}", none);
    }
    // a file that was changed by hand
    let odd = r#"{"state":"running","objective":"x","round":99,"max":9999,"steps":[{"text":"a","check":"c","state":"in_progress"},{"text":"b","check":"c","state":"in_progress"}]}"#;
    let odd = Goal::of_file(&json::parse(odd).unwrap()).unwrap();
    assert_eq!((odd.round, odd.max, states(&odd)), (99, 200, vec!["in_progress", "pending"]));
}
