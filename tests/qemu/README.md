# QEMU determinism stage

`scenario/` is a `no_std`, no-alloc crate shared by the host hash test and the
bare-metal firmware. It encodes 24 telemetry frames through the fixed-storage
engine, decodes every frame, and folds frames, decoded values and both
predictor state sets into three FNV-1a64 digests.

`firmware/` is excluded from the workspace and builds only for
`thumbv7em-none-eabi` (soft float). It uses `cortex-m-rt` and semihosting to
print the digests under `qemu-system-arm -M mps2-an386 -cpu cortex-m4`.

Run the whole comparison with:

```sh
pixi run qemu-determinism
```

The task prefers `qemu-system-arm` on `PATH`; set `QEMU_SYSTEM_ARM` to an
absolute path if it lives elsewhere. On Linux x86_64, if neither is available,
the script downloads and caches a pinned Ubuntu 22.04 QEMU bundle under
`.pixi/`. The Jenkins image should still provide QEMU because the stage is
wired into `pixi run check` / `pixi run ci`.
