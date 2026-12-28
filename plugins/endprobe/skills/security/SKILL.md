---
name: security
description: Test an API's authentication and authorization with Endprobe. Use when asked to check API security, access control, broken object level authorization (IDOR), token handling or privilege escalation on the user's own API.
---

# Test an API's access control with Endprobe

What to check, if given: $ARGUMENTS

Only test APIs that the user owns or may test, on a development or test server. If that is unclear, ask first.

1. Find the API with `list_apis` and its endpoints with `list_endpoints`. Set it up first if needed.
2. Note endpoints whose document declares no security. Compare them with the code, and report those that look as if they should be protected.
3. Use `generate_security_tests` for each protected endpoint. It covers missing, invalid, expired and unsigned credentials, and extra privilege fields.
4. Use `generate_behavior_tests` for access to other users' records, sign-up with a role, tokens after signing out, and passwords in responses. It needs a second account: it signs one up if the API allows that. Otherwise ask for one, and add it with `configure_auth` and the name `other_user`. If its notes say that something was left out, report that as not tested.
5. If the source is available, read the handler of every chosen endpoint and write cases for what generated tests cannot know:
   - Queries for a record by ID that do not filter by its owner, also for nested records, exports, files and bulk actions.
   - Endpoints that check that a user is signed in, but not what role they have. Use `auth_as` with an ordinary account.
   - Fields copied from the body into the record, such as `role`, `owner_id`, `price` or `status`.
   - Codes and links for invitations, password resets and verification: used twice, expired, or used by someone else.
   - Checks before a write that several requests can pass at once. Use `parallel` and assert on `succeeded`.
   End each case with a step that proves its point, such as the owner reading the unchanged record.
6. Save the cases as their own suite, run it, and call `analyze_failure`.
7. Check each finding with `get_failure_details` before reporting it. A 404 in place of a 403 is fine. A 200 with someone else's data is not. A 500 is a bug, but not proof of access.

List confirmed findings by severity. For each one, give the endpoint, the request, what came back, what should have, and the place in the code to fix. Then list what was not tested. These tests do not replace a full security review, so do not call the API secure.
