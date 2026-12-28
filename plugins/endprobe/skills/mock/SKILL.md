---
name: mock
description: Run a mock server for an API with Endprobe. Use when a frontend, client or test needs an API that is not built or reachable yet, or when asked to mock or fake a backend, or to simulate errors and slow responses.
---

# Mock an API with Endprobe

What to mock, if given: $ARGUMENTS

1. Find the API with `list_apis`. If it is not registered, use `register_api` with the URL it will have, then `discover_api` with its OpenAPI document. If there is no document, write one from how the code calls the API, show it to the user, and pass it as `spec_document`.
2. Call `create_mock_server`. Its `url` takes the place of the real base URL.
3. If `serving.running` is false, tell the user that a small server has to run in the background, and run `serving.start_command` once they agree. Without a shell, give them the command. If the port is taken, let them choose another one on the left side of `-p`, and set `ENDPROBE_PUBLIC_URL` to match.
4. Send one request to the mock to check it. Then point the client at it through its own setting, such as an environment variable. Do not write the address into its code.
5. Use `set_mock_response` for what the client must handle: an error, an empty list, or a slow answer with `delay_ms`. `times` makes it temporary, such as failing twice and then working. For a single call, the header `x-mock-status` asks for a documented status.
6. If the client gets an error it does not expect, `list_received_requests` says why the mock refused the request. The client is usually wrong there, so correct it before turning a check off.

A new mock starts with an example record. It remembers what is created, changed and deleted until it is reset or restarted. It does not filter, sort or split lists into pages.

Report the URL, which setting points to it and how to go back to the real API. Say that a mock shows that the client fits the document, not that the real API does.
