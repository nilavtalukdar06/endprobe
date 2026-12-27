---
name: load
description: Load test an API with Endprobe. Use when asked how fast an endpoint is, how it behaves under concurrent users, or to check latency, throughput or error rate against a limit.
---

# Load test an API with Endprobe

What to measure, if given: $ARGUMENTS

1. Find the test case to repeat with `list_test_suites`. If there is none, save a small one that does what a real user does and checks the status. If it creates records, let its last step delete them.
2. Run the case once with `run_test_case`. A case that fails alone says nothing under load.
3. Tell the user the target server, the number of users and the duration, and wait for their agreement. Never load a production server, or a server that belongs to someone else.
4. Start small: `run_load_test` with 2 users for 10 seconds. Then use the size the user asked for, or raise the users in steps, such as 5, 10, 25 and 50, until response times climb or errors appear. Set `thresholds` if the user named limits.
5. Compare the steps. Throughput that stops growing while response times climb shows the limit. Look at `steps` for the slowest request and at `top_errors` for the first thing that breaks.

Report requests per second, the 50th, 95th and 99th percentile, the error rate, and whether each threshold was met. Name the slowest step and a likely cause in the code, such as a query in a loop. Say that the load came from one computer, so this compares versions and finds slow endpoints, and does not prove production capacity.
