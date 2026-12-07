---
cairn: spec
capability: testing
status: current
---

# Testing

Where the tests live.

### Requirement: Public-API tests live in tests/

A test going through the public API SHALL live in tests/, the scripted host in tests/scripted/mod.rs; src/ SHALL hold only unit tests of private items. A test SHALL never widen the API.

#### Scenario: A coroutine test

- GIVEN a test driving a public coroutine on the scripted host
- WHEN it is written
- THEN it lives in a topical file of tests/, in a submodule named after the source file
