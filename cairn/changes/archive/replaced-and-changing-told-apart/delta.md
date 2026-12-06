---
cairn: delta
change: replaced-and-changing-told-apart
---

## ADDED Requirements

### Requirement: A replaced or changing mbox is told apart

The error of every coroutine that can hold one SHALL give the mbox another program replaced behind the locks of a write through `mbox_replaced`, and the mbox an index sync gave up on as changing through `mbox_changing`, each error answering for itself and for the errors it wraps. The client error SHALL give both whichever coroutine failed, so a caller can offer a retry without naming a nesting. A rewrite that kept or left its temporary file (`MboxEntryUpdateError::Interrupted`, `TempLeft`) SHALL answer neither, whatever stopped it. Each answer SHALL be a match naming every variant, so an error gaining a variant, or the client error a coroutine, does not compile until it answers.

#### Scenario: A move whose source was replaced

- GIVEN a move whose copy is done, and another program replacing the source once the removal locked it
- WHEN the client error is asked `mbox_replaced`
- THEN it gives the path of the source

#### Scenario: A rewrite stopped half way through its copy back

- GIVEN a rewrite whose copy back wrote once before finding the mbox replaced
- WHEN its error, naming the temporary file kept, is asked `mbox_replaced`
- THEN it gives none

#### Scenario: A move whose source keeps changing

- GIVEN a move whose removal syncs a source another program rewrites in place on every pass
- WHEN the client error is asked `mbox_changing`
- THEN it gives the path of the source

## MODIFIED Requirements

## REMOVED Requirements
