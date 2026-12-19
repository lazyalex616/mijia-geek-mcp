# Automation writes

## Purpose

Editing clients can predict what will change, detect stale input and recover from interrupted hub operations without deleting unrelated state.

## ADDED Requirements

### Requirement: Preview and apply agree
The service SHALL use the same candidate graph, planned variables, checks and change report for preview and commit given identical inputs and hub state. A preview SHALL send no mutation. A rejected input SHALL create no placeholders or variables. A confirmed no-op SHALL avoid saving the rule and restarting its timers.

#### Scenario: Change a single value
- **WHEN** an editor reduces one speaker volume limit from 60 to 50
- **THEN** preview lists only that logical change and preserves all other nodes and positions
- **AND** an unchanged base produces the same candidate on commit, with one final rule save

#### Scenario: Invalid action with a new variable
- **WHEN** a request declares a variable and also sets a property outside the device range
- **THEN** both modes report the same validation issue, without creating the variable or changing the rule

#### Scenario: Change metadata only
- **WHEN** the request only renames or disables a rule with missing positions
- **THEN** existing nodes, coordinates, extra fields and the other metadata are retained exactly

### Requirement: Revision and concurrency policy
The service SHALL serialize hub mutations from fresh read through final outcome. Every existing-rule change, including a preview, patch, full text or JSON replacement, metadata change, toggle or deletion, SHALL require a matching `baseHash`. An explicit card move or full layout SHALL also require `baseLayoutHash`. It SHALL honor every supplied revision and stop on missing, malformed or stale required values before creating variables or changing hub state.

#### Scenario: Client omits the revision
- **WHEN** a caller omits the content revision, sends a blank value or supplies only the layout revision on any existing-rule write
- **THEN** the operation rejects the request and directs the caller to read the rule before applying a new edit
- **AND** it neither substitutes the current revision nor writes any dependent resource

#### Scenario: Change the layout through a different entry point
- **WHEN** a request moves an existing card through positions, merge, replacement or full layout without the saved layout revision
- **THEN** it fails before making changes even when the required content revision matches

#### Scenario: Two clients share a base
- **WHEN** two clients submit different logical edits with the same content revision to one running service
- **THEN** the second operation compares against the first operation's saved state and returns a conflict without writing

#### Scenario: A user moves a card in the native app
- **WHEN** the hub already contains a different layout at the last check before a move with `baseLayoutHash`
- **THEN** the service refuses that move even when the logical revision matches

#### Scenario: An independent writer changes metadata
- **WHEN** rule metadata changes before the service's final check
- **THEN** the service retains unrelated edits or reports a conflict, without silently replacing missing metadata with defaults
- **AND** the service does not claim atomic exclusion of independent hub clients after the check

### Requirement: Variable and rule ownership
The service SHALL preserve local scope `R<graphId>`, the global namespace and explicit third-party scopes. It SHALL validate type, reuse matching declarations, refuse conflicts, and remove only resources confirmed to belong to the failed operation. It SHALL refuse to remove referenced variables or infer absence from failed reads.

#### Scenario: Create with local variables
- **WHEN** a valid rule needs a new scope before its variables can be installed
- **THEN** a disabled placeholder precedes variable creation and the enabled state requested by the client applies only to the validated final rule

#### Scenario: Existing variable and a failed creation
- **WHEN** an existing declaration is reused and a later step definitively fails
- **THEN** the existing variable survives and any failed cleanup is reported by ID

#### Scenario: Concurrent variable deletion and new reference
- **WHEN** one client deletes a variable while another client of the same service adds a reference to it
- **THEN** the later operation checks the resulting state and cannot leave a newly dangling reference

#### Scenario: Partial delete
- **WHEN** the hub confirms removal of the rule but refuses cleanup of its local variables
- **THEN** the result identifies the deleted rule and remaining scope and never suggests repeating the rule deletion

### Requirement: Durable drafts and bounded batches
Drafts SHALL survive restart and container replacement on the same private volume. The service SHALL use cross-process locks and atomic file replacement without a database. It SHALL retain the 30-minute inactivity window, 20 draft limit, 25-node append limit, 128 KiB append limit and 500-node or 2 MiB per-draft node limit. Invalid edits or storage failures SHALL NOT replace a previously valid draft. Discarding a draft SHALL NOT delete a saved rule.

#### Scenario: Duplicate batch and invalid edit
- **WHEN** a caller resends equivalent nodes with reordered JSON keys, then attempts a conflicting duplicate ID
- **THEN** the first operation adds zero nodes, the second fails, and the draft retains its order and content

#### Scenario: Restart after draft commit began
- **WHEN** a client resumes an interrupted commit
- **THEN** the same reserved rule ID is reconciled with the hub before further work; a matching completed rule returns its ID and an unrelated rule is left intact

#### Scenario: Concurrent draft owners
- **WHEN** two processes sharing a local state directory try to commit the same draft
- **THEN** only a single owner can attempt the hub write and the other receives a busy or already-committed result

#### Scenario: Two writers append different cards
- **WHEN** independent processes add distinct nodes to the same editable draft in one state directory
- **THEN** each acknowledged change survives reload and neither process can resurrect a discarded draft using stale memory

### Requirement: Uncertain outcomes are explicit
The service SHALL distinguish a confirmed save, a definite rejection, partial success and an unknown result. On a lost response it SHALL reconcile using bounded read-only checks against the original hub. It SHALL NOT issue a second mutation or destructive compensation solely because a write timed out.

#### Scenario: Saving succeeds but acknowledgment is lost
- **WHEN** the recorded rule ID, expected normalized contents, metadata and relevant variables are confirmed on the hub
- **THEN** the operation returns a success receipt and does not repeat the save

#### Scenario: State cannot be established
- **WHEN** the connection fails after submission and the affected state cannot be verified
- **THEN** the caller gets an explicit unknown outcome with the available IDs and recovery action
- **AND** dependent writes stay blocked until reconciliation or an explicit operator decision; the service does not remove a variable of uncertain ownership

#### Scenario: One variable in a batch loses its receipt
- **WHEN** a timed-out variable creation can be read back with its original type, value and display name but a later step is rejected
- **THEN** the observed variable is retained, and only acknowledged creations with unchanged identity and no references are eligible for compensation
- **AND** an incomplete read keeps the affected rule and variables on hold

#### Scenario: A confirmed save outlives a draft
- **WHEN** the hub has saved a rule but its draft expired, was discarded or cannot be persisted
- **THEN** the response still identifies the saved rule and warns about draft state without inviting another submission

#### Scenario: A request is blocked before dispatch
- **WHEN** the first write cannot be sent or a different operation already holds the resources
- **THEN** an unused draft reservation returns to editing and the earlier operation retains its original recovery record
- **AND** a timeout after dispatch still requires confirmation on the original hub

#### Scenario: A read fails between writes
- **WHEN** a prerequisite read is rejected after an acknowledged creation
- **THEN** no compensation runs and the service reports partial completion with the affected identifiers
- **AND** accepting a partial outcome requires the exact reviewed record and a matching read on the original hub

#### Scenario: A deleted graph and its empty local scope are already settled
- **WHEN** an ordinary rule deletion has an intermediate record and read-back on the original hub confirms the graph is absent before and after checking its local scope
- **THEN** the service may clear only that exact record if the scope is absent or empty, without submitting another change
- **AND** a remaining variable, unreadable response, replacement hub or changed record must prevent automatic clearance
