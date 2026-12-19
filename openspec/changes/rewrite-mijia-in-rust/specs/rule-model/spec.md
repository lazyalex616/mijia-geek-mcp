# Rule model

## Purpose

Clients can move between Mijia's native graph and compact text while preserving the parts of a rule they did not edit.

## ADDED Requirements

### Requirement: Lossless node interchange
The service SHALL support the 26 reference node kinds below. Converting a saved graph to text and applying it without edits SHALL preserve node order, port order where meaningful, outgoing target order, empty branches, properties, notes, unknown fields and saved card state. It SHALL use explicit differences or a raw node when shorthand is lossy.

#### Scenario: Every reference card has a round trip
- **WHEN** a fixture for each group is exported and re-imported against its original rule
- **THEN** every node retains its original ID, kind and semantics, including all empty output lists

| Group | Node kinds |
| --- | --- |
| Devices | `deviceInput`, `deviceOutput`, `deviceGet`, `deviceInputSetVar`, `deviceGetSetVar` |
| Time | `alarmClock`, `timeRange`, `delay`, `eventSequence`, `statusLast` |
| Logic | `signalOr`, `logicOr`, `logicAnd`, `logicNot`, `condition`, `register` |
| Flow | `loop`, `onlyNTimes`, `counter`, `modeSwitch`, `onLoad` |
| Variables and notes | `varChange`, `varGet`, `varSetNumber`, `varSetString`, `nop` |

#### Scenario: Future card or unusual note
- **WHEN** a saved node has a vendor extension, unsupported rich-text attributes or a field that shorthand cannot reproduce
- **THEN** read/export preserves that information and a write that cannot retain it fails explicitly before sending anything

### Requirement: Consistent compact syntax
The service SHALL support existing aliases, named and positional ports, escaped literals, expressions, `var` declarations, `@pulse`, `@tts`, `+{...}` differences, `raw` nodes and Markdown note blocks. It SHALL resolve device IDs before names, report ambiguous names and resolve links against both edited and unchanged nodes. Diagnostics SHALL identify the offending line or node.

#### Scenario: Patch adds a node and replaces an existing one
- **WHEN** a replacement refers to a new node and that node points to an existing multi-input card
- **THEN** the service resolves all targets in the same edit and retains ports used by untouched sources

#### Scenario: Text looks like control syntax
- **WHEN** a note contains a line beginning `# id:` or a quoted string contains `->`
- **THEN** these values remain literal and neither changes the rule ID nor creates a link

### Requirement: Date and duration semantics
The service SHALL distinguish the daily preset, weekday selections, legal workdays and legal holidays. A change to date selection on an existing timer or range SHALL be reported. Legacy timer units SHALL survive a round trip. Invalid new clock values, coordinates, day numbers or fractional solar offsets SHALL fail with an explanation.

#### Scenario: Clock edit without day changes
- **WHEN** the user changes only the hour of a legal workday timer
- **THEN** the day filter and unrelated card configuration remain unchanged

#### Scenario: Preset and custom selection
- **WHEN** two timers use `{}` and `{"day":[0,1,2,3,4,5,6]}` respectively
- **THEN** only the first omits `days=` and both regain their distinct filters on import

### Requirement: Separate identities for content and layout
The service SHALL preserve the existing 16-hex-character content and layout hash formats, including compatibility with exported files. The content hash SHALL ignore card positions and object key order and retain node and array order. The layout hash SHALL track per-ID coordinates and dimensions independently of logical fields and node order.

#### Scenario: Move a card
- **WHEN** a client changes only one card's coordinates
- **THEN** the content hash is unchanged, the layout hash changes, and the receipt lists the moved ID without a logic edit

#### Scenario: Reorder nodes
- **WHEN** a full replacement changes only the node order
- **THEN** the content revision changes, the layout revision stays the same for fixed cards, and the request is not discarded as a no-op

### Requirement: Structural and capability validation
The service SHALL validate IDs, typed fields, declared ports, required condition sources, durations, supported comparisons, device capabilities and variable references. Action inputs SHALL be checked against the corresponding service and parameter. Errors SHALL block the affected write. Legacy layout and multiple incoming wires SHALL be distinguishable from invalid links.

#### Scenario: Disconnected condition
- **WHEN** a condition lacks its state source or a wire points to an undeclared input
- **THEN** validation identifies the affected node and rejects the change

#### Scenario: Membership comparison versus a write
- **WHEN** a client compares an integer property with `include` or sets a constant on an enumerated property
- **THEN** each comparison member is validated individually and a write accepts one permitted scalar
- **AND** an invalid type, access mode, enum member, range or step prevents the write

### Requirement: Preserve the native canvas
An inspection SHALL report missing positions without inventing them. Incremental placement SHALL retain existing coordinates, measured dimensions and `cfg.simplified` when omitted for the same card kind. Full layout SHALL honor pinned cards. Writes SHALL reject overlaps involving newly placed or moved cards and report existing overlaps separately. Routing estimates SHALL be labeled as estimates.

#### Scenario: Check an unpositioned card
- **WHEN** a client requests a saved layout without placement options
- **THEN** the missing ID is visible, no preview revision is returned, and no state changes

#### Scenario: Preview a full layout
- **WHEN** a full-layout preview moves unpinned cards
- **THEN** pinned positions stay fixed and the response distinguishes saved and proposed layout revisions

### Requirement: Focused reads and diagnostics
The service SHALL support compact summary, full graph, selected IDs, text, focused neighborhoods, conditional reads, cross-rule filtering and log summaries. A conditional read compares node content only. Counts SHALL cover the complete matching time window before a display limit. A text match inside a note SHALL return that note with its ID.

#### Scenario: Diagnose the last hour of a rule
- **WHEN** a caller requests counts for a node whose matching log exceeds the line limit
- **THEN** the count includes all matching executions, omits completion markers and is independent of LF or CRLF endings

#### Scenario: Bounded context
- **WHEN** a client requests only the neighbors of a selected card
- **THEN** the returned text contains only the requested neighborhood and reports unknown IDs while the revisions describe the complete graph
