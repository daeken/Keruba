# Xavier wired exchanges and TCP window recovery

Two capture sessions on 2027-01-01 exchanged deterministic data between Keruba on
Jetson AGX Xavier and a Mac Studio on wired Ethernet. The client binary
and the original Python peer have identical SHA-256 digests in both
archives. Each attempt verified a request and reply at UDP payload
lengths 1, 61, and 1,472 bytes. Each completed TCP session verified
2 MiB in each direction.

On `a9515a4`, the original Studio peer timed out in
the first upload. Keruba reported its TCP upload deadline. The capture
shows 1,250,708 upload bytes cumulatively acknowledged and zero download
bytes. The Studio emitted eight zero-window ACKs in five episodes. Its
final window reopened at 23:37:49.927536 UTC, 12.435 ms after the first
zero ACK of that episode. The precomputed peer then passed, and a retry
with the original peer also passed more slowly.

With the TCP timer fix in `de77202`, all five sessions passed in order.
The Studio ran the original peer first, then alternated precomputed peers
with paused and normal reads. The pause setting was 80 ms per 256 KiB.
In the final session, Keruba launched the exchange in the background,
completed two storage read probes in the same shell, and waited for the
exchange. The five sessions verified 10 MiB TCP and 15 UDP datagrams in
each direction.

| Run | TCP SYN, UTC | Xavier upload / download (ms) | Studio receive / send (ms) | Studio zero ACKs / reopens |
| --- | --- | ---: | ---: | ---: |
| wired58-one | 23:37:45.669740 | deadline / — | timeout / — | 8 / 5 |
| wired58-fast | 23:40:40.882613 | 307 / 404 | 306 / 378 | 0 / 0 |
| wired58-two | 23:43:12.047296 | 9,417 / 445 | 9,456 / 379 | 13 / 7 |
| wired59-slow | 23:46:24.329748 | 8,346 / 444 | 8,383 / 381 | 21 / 9 |
| wired59-pause1 | 23:46:41.907939 | 8,476 / 399 | 8,475 / 374 | 12 / 7 |
| wired59-fast1 | 23:46:58.024654 | 297 / 401 | 297 / 376 | 0 / 0 |
| wired59-pause2 | 23:47:03.784056 | 7,469 / 398 | 7,469 / 373 | 10 / 7 |
| wired59-both | 23:47:36.829869 | 263 / 395 | 263 / 371 | 0 / 0 |

Transfer durations come from each endpoint's monotonic clock. UTC times
come from the Studio Ethernet capture. A zero-window ACK is an ACK-bearing
TCP segment with a zero advertised receive window. The count excludes
SYN and RST. A reopen is the next positive window from that receiver.
The capture's outstanding-byte estimate is the observed sender payload
high-water mark minus the receiver's cumulative ACK.

The first 56-byte ping group received four of five replies. The capture
shows an ARP request and reply just after the first unanswered echo.
The first 1,472-byte group and both repeat groups returned five of five
replies each. Two 272-byte diagnostic pings during the stalled upload
also returned. After the fix, five 56-byte and five 1,472-byte probes
all returned between the fourth and fifth sessions.

[transcript.txt](transcript.txt) contains selected Keruba console and
peer verification lines, including the timeout and both clean shutdowns.
[wire.json](wire.json) preserves the packet-derived chronology, byte
counts, ping groups, and window episodes. [record.json](record.json)
pins the released files and the private inputs used to produce them.

Run `python3 check.py` to verify the public record. With local copies of
the private captures, replay one or both projections with
`python3 check.py --exchange-archive "$EXCHANGE_ARCHIVE" --flow-archive "$FLOW_ARCHIVE"`.
