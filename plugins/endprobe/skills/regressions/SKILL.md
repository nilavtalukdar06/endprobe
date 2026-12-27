---
name: regressions
description: Compare API test runs with a baseline in Endprobe. Use when asked whether a change broke an API, to save a known good state before a refactoring, or to compare behavior before and after.
---

# Find API regressions with Endprobe

What to compare, if given: $ARGUMENTS

1. Find the suite with `list_test_suites`. It shows the baselines too.
2. **No baseline yet:** run the suite on the version that is known to be good, and call `create_baseline` if it passed. If the code has already changed, say that a baseline made now would record the changed behavior. Offer to check out the earlier version, and do not switch branches without asking.
3. **Baseline exists:** call `refresh_api_schema` and note which endpoints were added, removed or changed. Run the suite, then call `detect_regressions` with the new execution.
4. For each regression, use the changes in the code to decide whether it was intended. A removed field or a changed status can break clients even if it was.
5. Save a new baseline only after the user confirms that the new behavior is intended.

Report regressions by severity with the old and the new behavior, the likely cause in the code, and whether clients would break. Mention changed endpoints that no test covers.
