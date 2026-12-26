---
cairn: delta
change: family-rulings-2026-12-07
---

## ADDED Requirements

### Requirement: Public-API tests live in tests/ (testing)

A test going through the public API SHALL live in tests/, the scripted host in tests/scripted/mod.rs; src/ SHALL hold only unit tests of private items. A test SHALL never widen the API.

#### Scenario: A coroutine test

- GIVEN a test driving a public coroutine on the scripted host
- WHEN it is written
- THEN it lives in a topical file of tests/, in a submodule named after the source file

## MODIFIED Requirements

### Requirement: A client trait pair (client)

"their error and the vocabulary token, without `std`" becomes "their error (`client::error::MboxClientError`) and the vocabulary token, without `std`", and "The `std` feature SHALL offer `MboxClientStd`" becomes "The `std` feature SHALL offer `client::std::MboxClientStd`".

## REMOVED Requirements
