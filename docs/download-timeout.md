# Windows 0.2.2 download timeout

Relay poll responses, including package chunks, may take up to 240 seconds
instead of 120 seconds. This is a fixed total request limit, not a renewable
idle timeout. The existing 310-second server command deadline still applies.
Heartbeat requests retain their independent five-second timeout; other requests
retain twenty seconds and connection establishment retains five seconds.
Cancellation, command expiry, receipt handling and non-replay behavior are
unchanged. This does not increase download speed or recover an interrupted job.

The focused packaged-runtime check streams a synthetic 4 MiB response over
125 seconds, then requires another poll on the same connection generation and
at least 25 successful heartbeat requests. It sends no device commands; normal
startup only observes the host and enumerates USB devices. The regression mode
checks that the previous executable reconnects at its original 120-second limit.

```powershell
python tests/runtime_slow_download_probe.py --runtime target/release/visor-companion.exe --evidence target/slow-download-probe
```

Use a new evidence directory for each run. To compare the previous published
build, pass its verified executable and `--expect-old-timeout`. Existing runtime
checks also cover the five-second heartbeat timeout, prompt cancellation while
HTTP is stalled, and command deadlines that include response transfer time.
