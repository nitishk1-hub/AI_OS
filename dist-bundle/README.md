# AIOS — Linux x86_64 (standalone OS)

Run `aiosd-linux-x86_64` directly (no distro required) or as PID 1 via the initramfs on the `target/vm` branch.

```
chmod +x aiosd-linux-x86_64
./aiosd-linux-x86_64 demo     # full self-check
./aiosd-linux-x86_64 face     # visual face: http://127.0.0.1:9811
./aiosd-linux-x86_64 legal    # compliance audit
```

See INSTALL.md for systemd/service setup and model installation.
