---
cairn: delta
change: replaced-by-its-variant
---

## ADDED Requirements

## MODIFIED Requirements

### Requirement: A write never reaches a file its locks do not cover (write)

"(pimalaya-stream's `FsHost` answers `FsError::Failed` of kind `io::ErrorKind::StaleNetworkFileHandle`, the request writing nothing)" becomes "(the host answers `FsError::Replaced`, as pimalaya-stream's `FsHost` does, the request writing nothing)".

The paragraph "Telling that refusal apart is std-only [...] keeps and names its temporary file as if that write had landed." becomes "The refusal SHALL be told apart by that variant alone, which carries no std error: a build without the `std` feature (an io-free host on `client` alone) fails as the mbox replaced as a build with it does, and a rewrite whose copy back was refused at its first write removes its temporary file." With the scenario:

#### Scenario: A host without std refusing the copy back

- GIVEN a build without the `std` feature, and a host answering `FsError::Replaced` to the first write of a rewrite's copy back
- WHEN the rewrite runs
- THEN it fails as the mbox replaced, its temporary file removed, and the mbox untouched

## REMOVED Requirements
