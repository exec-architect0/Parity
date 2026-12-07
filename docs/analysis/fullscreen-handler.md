# Fullscreen host-handler registration: anchors and fingerprints

Recorded from build 2.748.0.1527 (`libroblox.so`, sha256
`ca6822c705888047e066bb9cfbb883cf316cc75a324680aff0cbd2b554771ab4`).
`crates/cordial-runtime/src/fullscreen_handler.rs` derives every address at
startup by pattern; nothing below is hardcoded in the shipped code except the
masked fingerprints, which are the fail-closed gate: a build whose codegen
differs fails the match and the feature disables itself.

## Call chain being completed

`GuiService:ToggleFullscreen` (impl `0x47dbdaa`) constructs the string
`"ToggleFullScreen"` (rodata `0x50a640`), loads the map wrapper from
`*(manager + 0x848)`, interns the key (`0x1f8f30a`), and calls the find helper
(`0x47ec8a0`). On a hit it requires handler byte `+0x18 == 0`, calls query
(vtable `+0x10`, nonzero required), computes the target via `0x218bb22(this)`,
and calls apply (vtable `+0x30`, `(handler, target)`).

## Layouts (as read from the find/insert disassembly)

Hash table (at wrapper+8): `+0x00` bucket array, `+0x08` bucket count,
`+0x10` first node, `+0x18` element count, `+0x20` max load factor (float).
Node (0x28 bytes): `+0x00` next, `+0x08` cached hash, `+0x10` interned key
pointer (equality is pointer identity), `+0x18` value `shared_ptr`
(`__ptr_` at +0x18, control block at +0x20 *inside the value*, i.e. node+0x20
is the control pointer — see the module for the divergent-pointer treatment).
Find helper recurses into an overflow wrapper at wrapper+0x58 on a miss;
registration does not use the overflow chain.

Hash: murmur-style finaliser over the interned key pointer value, constant
`0x9ddfea08eb382d69`, xor-shifts of 47. Bucket index: `hash & (count-1)` when
count is a power of two (popcount ≤ 1), else `hash % count` (with the
`hash < count` fast path).

## Fingerprints (masked; 0x00 = wildcard over rel32/disp32)

Recorded in `fullscreen_handler.rs` as `PRINT_GETTER`, `PRINT_INTERNER`,
`PRINT_INSERT`, `PRINT_SETTER`. The setter fingerprint is load-bearing in a
second way: its template bytes at displacements 18–21 are the RIP-relative
load of the settings-singleton slot, masked out — the setter resolves the
singleton itself, so calling it needs no derived singleton address.

## Gates, in order

1. Key string exact-boundary unique in file-backed ranges.
2. Exactly one lea xref candidate parsing to (getter, map disp, interner,
   find) with all fingerprints matched; find's callee contains the hash magic.
3. Insert function uniquely identified (magic + 0x28 alloc + element-count
   increment + fingerprint).
4. Manager uniquely found by structural scan (never by calling the getter):
   exactly one distinct aligned pointer in writable file-backed ranges whose
   `+map_disp` field is a wrapper with sane table header and chain length
   equal to element count.
5. Find-before-insert must miss (present ⇒ stand down permanently).
6. Insert via engine `__insert_unique`; node key/value shape asserted.
7. Read-back: replicated find lands on our node; full chain count equals
   element count. Failure ⇒ unlink rollback (abandon node memory, never free
   through the wrong allocator) and disable.

## Live checklist (not yet run)

- `[fullscreen-handler] enabled …` at startup; no `disabled stage=` line.
- Row click → window toggles to the engine's target; second click returns.
- Row indicator agrees with the window after reopening the page.
- `CORDIAL_FULLSCREEN_HANDLER=off` → falls back to the stdio-shim watcher;
  `CORDIAL_FULLSCREEN_ROW=off` additionally disables that.
- Any `disabled stage=` line in a report names the failed gate by stage and
  reason; offsets only, no absolute addresses.
