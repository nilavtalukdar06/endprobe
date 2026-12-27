---
name: security
description: Test an API's authentication and authorization with Endprobe. Use when asked to check API security, access control, broken object level authorization (IDOR), token handling or privilege escalation on the user's own API.
---

# Test an API's access control with Endprobe

What to check, if given: $ARGUMENTS

Only test APIs that the user owns or may test, on a development or test server. If that is unclear, ask first.

1. Find the API with `list_apis` and its endpoints with `list_endpoints`. Set it up first if needed.
2. Note endpoints whose document declares no security. Compare them with the code, and report those that look as if they should be protected.
3. Use `generate_security_tests` for each protected endpoint. It covers missing, invalid, expired and unsigned credentials, other users' records, and extra privilege fields.
4. The tests for other users' records need a record that belongs to a second account. Ask for a second test account, or create one in a setup case, and set the variable to that record's ID. Without it, say that this was not tested instead of guessing an ID.
5. Save the cases as their own suite, run it, and call `analyze_failure`.
6. Check each finding with `get_failure_details` before reporting it. A 404 in place of a 403 is fine. A 200 with someone else's data is not. A 500 is a bug, but not proof of access.

List confirmed findings by severity. For each one, give the endpoint, the request, what came back, what should have, and the place in the code to fix. Then list what was not tested. These tests do not replace a full security review, so do not call the API secure.
