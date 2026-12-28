# TRKR

TRKR is a personal day tracker: each date records what the user did or did not do in every twenty-minute slot of a fixed evening-to-midnight schedule.

## Language

**Day**:
One calendar date with its own independent tracking record. A Day is identified by its local date in `YYYY-MM-DD` form.
_Avoid_: Log, page, entry

**Hour row**:
One of the 18 fixed one-hour bands shown for a Day, running from 6–7 AM through 11 PM–12 AM.
_Avoid_: Time block, hour slot

**Slot**:
One of the three twenty-minute segments of an Hour row, ordered left to right: `:00–:20`, `:20–:40`, and `:40–:00`.
_Avoid_: Box, cell, interval

**Slot state**:
The tracking status of a Slot: Empty (untracked), Done (green, the user did what they intended), or Missed (red, the user did not). Both Done and Missed require a Note; Empty does not. Tapping a Slot never cycles its state; state changes are explicit in the Note editor.
_Avoid_: Status, mark, color

**Note editor**:
The overlay sheet opened immediately by tapping a Slot. An Empty Slot opens as a new Done Slot; a Done or Missed Slot opens with its current state and Note. It holds the Note field and explicit Done / Missed state buttons, a Done save button, and Clear (which removes the Slot state and both remembered Notes).
_Avoid_: Inline editor, popup, modal form

**Note**:
Text attached to a colored Slot state that describes what happened in that Slot. Done and Missed each have their own separate Note; an Empty Slot requires none and displays none.
_Avoid_: Comment, memo, hour note, description

**Done note**:
The Note belonging to a Done Slot, describing what the user did during that Slot. Every Done Slot has a non-empty Done note.
_Avoid_: Green note, activity note

**Missed note**:
The Note belonging to a Missed Slot, describing what the user did instead or what they did not do during that Slot. Every Missed Slot has a non-empty Missed note.
_Avoid_: Red note, excuse, reason
