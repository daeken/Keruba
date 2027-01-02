# Xavier Tegra SM message maps and compute mode options

Both probes ran on the same Jetson AGX Xavier under Jetson Linux R32.6.1 and Keruba. Each Keruba result was repeated and matched its Linux application output byte for byte.

- **Boot 136, kernel `07392e29`.** The [SM message mapping receipt](board-136.txt) covers two 4 KiB mappings with GPU kinds `0xca` and `0xcb`. The probe used fixed, cacheable, I/O-coherent mappings of ordinary IOVMM memory. After unmapping each message kind, it mapped and unmapped pitch kind zero with the same backing at the same reserved VA. The tested source is `8a9835ec`. [Address-space probe](../../../../xavier/cuda/as-modes/README.md#volta-sm-message-mappings)
- **Boot 137, kernel `93e78ddd`.** The [compute mode receipt](board-137.txt) covers ten mode requests across three C3C0 channels in two TSGs. The first TSG accepted CTA on both siblings and then accepted CILP. A CTA request from one sibling after CILP selection returned `EINVAL`, as did both later WFI requests. The second TSG also accepted CILP, and both accepted mode zero. The channels completed twenty guarded HOST releases, one before and one after each request. The tested source is `4ad4339d`. [Submission probe](../../../../xavier/cuda/user-submit/README.md)

The first probe checks mapping and VA reuse without submitting any GPU work. The second checks compute mode ioctl results and queue progress between completed jobs.

Run the public checker from this directory. The optional checks verify the Git revisions, compare the local application receipts, and validate staged static executable fingerprints. `BASELINE_ROOT` contains `native136`, `native137` and `cuda`.

```sh
python3 check.py
python3 check.py --git REPO --raw BOOT136 BOOT137 BASELINE_ROOT
```
