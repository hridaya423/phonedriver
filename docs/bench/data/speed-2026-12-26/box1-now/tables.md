| op | tool | n | p50 ms | p95 ms |
|---|---|---|---|---|
| tap | phonedriver | 50 | 3.1 | 5.0 |
| tap | phone-harness | 50 | 17.6 | 23.6 |
| tap | adb | 50 | 17.3 | 20.9 |
| tap, paced | phonedriver | 50 | 8.1 | 47.4 |
| tap, paced | phone-harness | 50 | 59.3 | 85.3 |
| tap, paced | adb | 50 | 22.5 | 37.4 |
| screenshot | phonedriver | 50 | 3.0 | 3.4 |
| screenshot | phone-harness | 50 | 100.5 | 112.9 |
| screenshot | adb | 50 | 86.2 | 96.4 |
| tap, device side | phonedriver | 50 | 1.5 | 3.4 |
| tap, device side | phone-harness | 50 | 15.6 | 49.8 |
| tap, device side | adb | 50 | 14.8 | 17.5 |
| tap, then what changed | phonedriver | 50 | 301.2 | 497.8 |
| tap, then what changed | adb | 50 | 2110.6 | 2189.0 |
| tree, Settings | phonedriver | 50 | 13.4 | 32.0 |
| tree, Settings | phone-harness | 50 | 2021.1 | 2140.5 |
| tree, Settings | adb | 50 | 1968.9 | 2034.1 |
| tree, Settings | phonedriver, unchanged screen | 50 | 9.2 | 12.3 |
| tree, Settings | phonedriver, settled | 50 | 8.5 | 20.9 |
| tree, list | phonedriver | 50 | 8.1 | 13.6 |
| tree, list | phone-harness | 50 | 1990.9 | 2023.1 |
| tree, list | adb | 50 | 1952.3 | 2030.2 |
| tree, list | phonedriver, unchanged screen | 50 | 8.1 | 11.5 |
| tree, list | phonedriver, settled | 50 | 6.5 | 8.7 |
| type 100 characters | phonedriver | 50 | 130.3 | 192.5 |
| type 100 characters | phone-harness | 50 | 6665.3 | 6910.6 |
| type 100 characters | adb | 50 | 6620.7 | 6724.8 |
| type 100 characters | phonedriver, mixed Unicode | 50 | 69.1 | 133.6 |
| cold start, first screen read | phonedriver | 10 | 595.1 | 631.0 |
| cold start, first screen read | phone-harness | 10 | 2063.0 | 2080.7 |
| cold start, first screen read | adb | 10 | 1955.8 | 2064.2 |

| op | adb / phonedriver (p50) | 95% CI | phone-harness / phonedriver (p50) | 95% CI |
|---|---|---|---|---|
| tap | 5.6x | 5.2 to 6.0 | 5.7x | 5.3 to 6.1 |
| tap, paced | 2.8x | 2.2 to 3.4 | 7.4x | 5.9 to 8.8 |
| screenshot | 29.1x | 28.4 to 29.6 | 34.0x | 33.2 to 34.7 |
| tap, device side | 9.9x | 8.4 to 12.1 | 10.4x | 8.9 to 12.8 |
| tap, then what changed | 7.0x | 5.8 to 7.0 | not supported |  |
| tree, Settings | 147.2x | 139.0 to 182.9 | 151.1x | 142.5 to 188.8 |
| tree, list | 240.6x | 218.1 to 255.7 | 245.4x | 222.4 to 260.9 |
| type 100 characters | 50.8x | 50.0 to 52.8 | 51.2x | 50.2 to 53.1 |
| cold start, first screen read | 3.3x | 3.1 to 3.5 | 3.5x | 3.3 to 3.7 |
