---
name: debug
description: Explain failing API tests from Endprobe and find the cause in the code. Use when an Endprobe run failed, an endpoint returns an unexpected status or body, or the user asks why an API test fails.
---

# Explain a failing API test

The run, test or endpoint, if given: $ARGUMENTS

1. Find the run with `list_test_executions`, or run the test the user means. Call `analyze_failure`. It separates likely API bugs from mistakes in the test setup.
2. For each group, read one example with `get_failure_details`: the request that was sent, the response and the assertion that failed.
3. Settle setup problems first: an unreachable server, expired credentials, a missing variable or an old document. Fix those in Endprobe, not in the API's code.
4. For a likely API bug, find the route in the code and follow the request to the line that explains the response. Read the server's log if there is one. Confirm it by sending the smallest request that shows the problem with `execute_request`.
5. If the code and the document disagree, say which one looks right and ask, instead of changing the test to match.
6. Fix the code only if the user asked for a fix. Then use `rerun_failed_tests`, and run the whole suite once to see that nothing else broke.

For each failure give the cause, the evidence, the file and line, and the fix. Say clearly when a cause is a guess.
