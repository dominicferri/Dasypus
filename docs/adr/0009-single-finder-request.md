# ADR-0009: One Finder request per operation

Status: accepted, 2026-12-04

## Context

Dasypus moves items to the Trash with `NSFileManager.trashItemAtURL`. For some items macOS answers with error 513 (no permission), for example items in a folder that cloud sync manages or items that belong to another user. Finder can move many of those items, and asks for an administrator password or Touch ID for items you do not own. When Dasypus asked Finder once per refused item, a review with many such items asked for the password many times.

## Decision

- An item that macOS refuses with error 513 is held back, and the operation goes on with the next item.
- After the last item, each held item is checked again with the same guard and identity check that admitted it. An item that no longer passes is reported with the same "path changed" message as before and is not sent to Finder.
- The remaining held items go to Finder in one `osascript` run. The script builds a list of aliases from its arguments and gives Finder one `delete` command for the whole list. A path that is already gone is skipped. The paths are arguments to the script, never part of its text.
- After the run, each item is checked on disk. An item that is gone counts as moved. An item that is still in place is reported with the macOS refusal, then "Finder could not move it either:" and the script's error output, or "the item is still in place" when there is none.
- An app's caches and data move only after the app itself moved. So an uninstall can make two Finder requests: one for the held apps, then one for the held caches and data of the apps that moved.
- In the result, items moved directly come first, in the order of the list. Items moved by Finder follow, in their own order.

## Consequences

- Finder asks for the password at most once per request: once for a Move to Trash, twice at most for an app uninstall.
- Refused items move at the end of the operation instead of in list order.
- When Finder fails for several items in one request, each of them shows the same error output.
- A terminal chat side path that macOS refuses is checked again after the main path of its conversation moved. Its guard then refuses it, so it stays and is reported as changed.
- No privilege is added: Dasypus still never runs as root and has no helper.
