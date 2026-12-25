---
name: review-code
description: Code, a diff or a pull request has to be judged, before a commit too.
---
# Review code

Change nothing unless the user asks for it.

1. Find out what the change is for: the user's words, the description, the commit messages, an issue.
2. See all of it: `git status`, then `git diff` (or `git diff main...HEAD`), and new files that git does not know yet. Read the functions around each change, not only the changed lines, and look for the callers of what changed.
3. Look in this order:
   - Correct: does it do what it is for? Follow one normal and one odd input through it. Nothing, limits, errors, a second call, two at the same time.
   - Safe: input from outside in shell commands, SQL, paths or HTML; missing checks of rights; passwords and keys in code or logs.
   - Data: can something be lost or half written? Do old files and callers still work?
   - Tests: do they fail without the change? What is not covered?
   - Clear: misleading names, copies of code that is there already, parts nobody needs.
   - Speed: only where the amount can become large, such as a query or a file read inside a loop.
4. Check each finding before you report it. Run a small example, or name the line and the input that goes wrong. Drop what you cannot support, or mark it as a question.

In the answer: the worst first. For each one the file and line, what goes wrong with which input, and a way to repair it. Keep must-fix and matters of taste apart. If you found nothing serious, say so, and say what you looked at.
