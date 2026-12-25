# Learning from failures

`/learn` turns something that went wrong into a rule for Qwen, but only if a test shows that the rule helps **and** you say yes. Rules that a model writes for itself without a test tend to make it worse, so there is no way around the test. The idea is from Self-Harness (arXiv 2606.09498).

It works in laptop mode with all tools only, in the terminal and in `kestrel gui` (menu, Learning). VM and dark web modes, scheduled tasks, `kestrel --plain` and `--tools none|web|readonly` do not have it. `KESTREL_LEARN=off` turns it off: nothing is noticed, and Qwen does not see the rules.

| Command | What it does |
|---|---|
| `/learn` | What went wrong lately, grouped and counted; the names of your tests; the number of rules |
| `/learn test NAME FILE... -- CHECK COMMAND` | Saves the last question of this chat as a test |
| `/learn try NAME` | Runs the test, lets Qwen propose one rule, and runs the test with it. A number of the list or nothing works, too |
| `/learn rules`, `/learn drop NUMBER` | The rules that Qwen sees; takes one out |
| `/learn forget` | Clears the list of failures |
| `/learn forget NAME` | Deletes a test |

## What is noticed

A turn that reached its limit of steps, a call that was blocked because it was repeated, the same kind of tool error three times in a turn, `/undo` right after an answer, a round of a goal that failed, and a check after changes to code that still fails at the end.

kestrel keeps the kind, the day, the tool, one short line of the error (it can quote a name or a piece of code) and the chat's id, never your question or a whole file. Lines that look like a password or key are left out. For pages, windows and servers only the tool is kept. The newest 200 are in `~/.local/share/kestrel/learn/failures.jsonl`, which only you can read. Nothing leaves the laptop.

## A test

Do it in the chat where it went wrong, right after the answer:

```
/learn test parser parse.py data.csv check:test_parse.py -- python3 test_parse.py
```

- **Files** are copies of what the question needs, from the folder kestrel was started in. A file that the last answer changed is copied as it was before. At most 20 files and 500 KB; private files and files with something like a password are refused.
- **`check:FILE`** is only for the check. Qwen does not get it, and it is put in place after the answer, so Qwen cannot change it.
- **The check command** runs with bash in the copy after each answer. It must end with an error if the result is wrong. The text of the answer is in the file `"$ANSWER"`, for example `grep -q 42 "$ANSWER"`.
- A test has only the question, not the chat before it. Questions with `/skill` or of a goal cannot be tests.

Write the check yourself, or read it well: the rule is only as good as the check. At most 10 tests.

## The comparison

`/learn try parser` first says what will run and how long it can take, and waits for your yes. Then:

1. The check runs once on the untouched files. If it passes, it cannot tell good from bad, and kestrel stops.
2. The test runs 3 times as it is. If it passes 3 times, there is nothing to gain, and kestrel stops.
3. Qwen sees the question, its last steps and what the check said, and writes one rule of at most 200 characters.
4. The test runs 3 times with the rule. If that is better, your other tests run 3 times without and 3 times with it.
5. You see a table. The rule can be kept only if the test passed more often with it and no other test passed less often. Then kestrel shows the exact rule and asks.

One run can take up to 3 minutes. Esc stops everything, and nothing is kept.

A kept rule is in the instructions of every new chat, at most 10 of them, after kestrel's own rules and with the note that your words and kestrel's questions come first.

**Three runs are few.** On a test that Qwen passes only sometimes, a rule that does nothing still looks better in about 1 of 3 tries by luck alone (calculated for tests that pass a third to two thirds of the time): 1 more pass in about 1 of 4, 2 or 3 more in about 1 of 10. kestrel says so when it asks. In the same way a good rule can be refused because another shaky test had bad luck. So trust 0 of 3 before and 3 of 3 after, and be careful with 1 more pass. Save more than one test, too: without a second one nobody sees what a rule makes worse.

**Not measured yet: whether Qwen's own rules help.** On 2026-12-25 plain Qwen (gsq) did 12 small tasks 3 times each: 8 passed always, and 4 failed at least once (0, 0, 1 and 2 of 3 passed). The whole cycle was run in `kestrel gui` with a pretend engine only. How often a rule of the real Qwen helps, does nothing or hurts is open.

## Safety

- Each run works in a new copy in a temporary folder that is deleted afterwards. It has the shell and the tools for files, and no web, windows, memory, skills or servers. Everything that kestrel would ask you counts as no. Commands that name your home folder, the folder the files came from, or programs such as `curl`, `pip` or `sudo` are refused.
- **There is no sandbox.** Laptop mode has none, and commands are judged by their words. A program that hides a path is not seen through. The commands of Qwen and your check run as you.
- Qwen cannot start `/learn`, and it has no tool for it. kestrel asks before Qwen touches the folder `learn/`, and puts its files back if a step changed them. A program that keeps running after the answer could still change them later; `/learn rules` shows what is there. While Qwen works in one kestrel, do not use `/learn` in a second one: the first cannot tell your change from Qwen's and takes it back, with a line that says so.
- A rule is a text of a model that may have read strangers' text. It is shown in full with hidden characters visible. Rules that mention approvals, permissions, secrets or addresses are refused, also if they were put into the file by hand.
