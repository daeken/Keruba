# Keruba's first wired connection

On **1 January 2027 at 23:30:13 UTC**, BusyBox `wget` in the Xavier's
Alpine shell printed a message delivered over the onboard Ethernet port.

```text
Keruba EQOS Marvell 88E151x rev 4 RGMII-ID 1000 Mb/s full duplex
Keruba eth0 DHCPv4 started
…
keruba-alpine$ wget -qO- http://[Studio]:18456/keruba
Hello, Keruba! From your Mac Studio over Xavier Ethernet.
```

[Console transcript](console.txt) · [First 17 observed frames](packets.tsv)
· [Recording and image hashes](record.json)

The [first driver build](https://github.com/daeken/Keruba/commit/f84c72bb19d2c65f58dc625da0336af57e87e671)
stopped when the MAC revision register read `0x1050`. The board had
GMAC 5.00. We had allowed only 4.x. It reached the Alpine shell with
both drives, and the driver left the port offline.

On the [next boot](https://github.com/daeken/Keruba/commit/74f42326de8939aa49850ac6cacd50e87f933169)
Keruba configured the PHY, negotiated full duplex and acquired a
DHCPv4 lease. The Studio saw Discover and Request broadcasts. The
switch did not deliver the unicast DHCP responses to the Studio's
capture. The shell reported the lease and the board answered ARP.
The Studio sent four pings. This build had ICMP echo replies disabled.

## What crossed the wire

The Studio accepted a connection from the board and served a 58-byte
greeting. The same body is in both the HTTP response and the serial
recording. Then it served the same binary file twice. The byte at offset
`i` was `(97 * i + (i >> 9)) & 255`.

| Check | Observed result |
| --- | --- |
| Two 131,072-byte downloads | Both SHA-256 hashes matched the source. |
| Direct TCP upload | The Studio compared all 131,072 bytes and returned a receipt. |
| HTTP POST of the binary | BusyBox sent a content length of zero for the file beginning with NUL. The Studio rejected it. |
| HTTP POST of its base64 text | The Studio compared all 177,064 bytes and returned a receipt. |
| Storage during the same session | Both read-only disk tests passed. |
| Controller shutdown | 333 received, 301 transmitted, zero reported drops or transmit errors. |

The packet counts cover traffic at the driver. The 17-frame file
covers the beginning of the filtered capture through the first HTTP
connection. Offloading on the Studio and switching on the LAN mean
that the capture and the driver can see different frame counts.
The `ifconfig` warning in this recording predates `/proc/net/dev`.

## Recheck the evidence

```sh
python3 -B compat/results/xavier-20270101/ethernet/check.py
```

The public files omit private addresses, cursor requests and two
BusyBox help screens. The checker also accepts `--archive PATH` for
the private extracted archive. With that input it matches the exact
serial range and the first capture against the complete ones, rebuilds
the public transcript and timeline and checks the boot files. Hardware
reproduction starts with the [Ethernet build](../../../../kernel/xavier/README.md#onboard-ethernet).
