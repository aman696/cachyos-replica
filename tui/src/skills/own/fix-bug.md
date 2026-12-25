---
name: fix-bug
description: Something is wrong, fails, crashes or is slow and has to be repaired.
---
# Fix a bug

1. Read what says how it should be: README, docs, comments, tests, the user's words. Write down each rule that has to do with the bug, one line each. If code and docs disagree, say so; do not guess silently.
2. Make the bug happen with one command that you can run again: a test, or a small script in a temporary folder. It must show the user's exact symptom. Do not change code before you have seen it fail. If you cannot make it happen, say what you tried.
3. Find the cause. Follow the wrong value back to the place where it first becomes wrong; that is often another file than the one that shows it. A comment can be wrong: believe what the program does. If there are several possible causes, write down what you would see for each, and test one at a time.
4. Repair it at that place, with the smallest change. No other clean-up.
5. Search the project for the same mistake elsewhere: copies of the code, near-equal functions, other callers.
6. Run the command from step 2 again, then the project's own tests, then one try for each rule from step 1.
7. Remove what you added only for the search: prints, scripts, test data.

If two repairs did not help, stop changing code. Undo them, go back to step 3 and look for facts that do not fit your idea.

In the answer: the cause, the change, and which commands you ran with what result. Say what you did not check.
