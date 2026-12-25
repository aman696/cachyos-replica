---
name: write-tests
description: Tests have to be written or repaired, or the user wants to work test-first.
---
# Write tests

1. Use the test tool, folder and style that the project has.
2. Test what a user of the code sees: input and result through the public function or command. Not private parts, and not how it is done inside.
3. Take the expected value from somewhere else than the code: the docs, an example worked out by hand, a known file. Never run the code and copy what it says, and do not calculate it in the test the way the code does.
4. One behaviour for each test, with a name that says it, such as `an_empty_cart_costs_nothing`.
5. Test the normal case first, then the edges that fit: nothing, one, many; the limit and one beside it; wrong input and its exact error; spaces, line breaks and other scripts in text; a second run.
6. See each new test fail once, for the right reason. For a repair, run it before the repair. For code that works already, break the code for a moment, look, and put it back.
7. Test-first means one test, then just enough code for it, then the next test. Not all tests at once.
8. A test gives the same result every time: fixed time and random numbers, its own temporary folder, no network, no waiting by the clock, none of the user's real files.

If a test fails, find out whether the test or the code is wrong. Never loosen, skip or delete a test only to make it pass; ask the user if the test itself seems wrong.
