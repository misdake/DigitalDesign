# Script contracts

- `check-layering.ps1` exercises the real workspace checker with in-memory Cargo
  metadata: same-system support, forbidden reverse/cross-system dependencies,
  frontend/CPU direction and independent modeling boundaries. It creates no
  checkout, package or build output.
- `check-source-hygiene.ps1` checks binary RIFF/WAVE recognition, normal text and
  renamed-text path detection, legacy names and generated boot arrays. It uses
  a bounded synthetic Git inventory and removes its owned temporary fixture.

Run from the repository root:

```powershell
& scripts/tests/check-layering.ps1
& scripts/tests/check-source-hygiene.ps1
```
