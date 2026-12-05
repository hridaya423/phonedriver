| op | tool | n | p50 ms | p95 ms |
|---|---|---|---|---|
| tap | phonedriver | 50 | 26.9 | 209.9 |
| tap | phone-harness | 50 | 113.8 | 244.5 |
| tap | adb | 50 | 96.8 | 134.1 |
| tap, paced | phonedriver | 50 | 32.5 | 47.4 |
| tap, paced | phone-harness | 50 | 181.8 | 1043.0 |
| tap, paced | adb | 50 | 61.8 | 377.1 |
| screenshot | phonedriver | 50 | 5.2 | 8.1 |
| screenshot | phone-harness | 50 | 272.4 | 301.7 |
| screenshot | adb | 50 | 229.5 | 248.9 |
| tap, device side | phonedriver | 50 | 4.4 | 16.7 |
| tap, device side | phone-harness | 50 | 34.6 | 108.7 |
| tap, device side | adb | 50 | 28.1 | 40.0 |
| tap, then what changed | phonedriver | 50 | 573.5 | 704.2 |
| tap, then what changed | adb | 50 | 2234.4 | 2325.7 |
| tree, Settings | phonedriver | 50 | 28.3 | 56.4 |
| tree, Settings | phone-harness | 50 | 2173.7 | 2289.2 |
| tree, Settings | adb | 50 | 2076.5 | 2162.8 |
| tree, Settings | phonedriver, unchanged screen | 50 | 16.9 | 35.3 |
| tree, Settings | phonedriver, settled | 50 | 2.9 | 45.0 |
| tree, list | phonedriver | 50 | 8.3 | 16.2 |
| tree, list | phone-harness | 50 | 2133.2 | 2223.7 |
| tree, list | adb | 50 | 2047.4 | 2129.1 |
| tree, list | phonedriver, unchanged screen | 50 | 7.6 | 16.3 |
| tree, list | phonedriver, settled | 50 | 7.4 | 14.7 |
| type 100 characters | phonedriver | 50 | 106.0 | 176.8 |
| type 100 characters | phone-harness | 50 | 3202.2 | 3650.7 |
| type 100 characters | adb | 50 | 3040.4 | 3445.7 |
| type 100 characters | phonedriver, mixed Unicode | 50 | 113.8 | 167.6 |
| cold start, first screen read | phonedriver | 10 | 932.6 | 1026.9 |
| cold start, first screen read | phone-harness | 10 | 2327.0 | 2386.7 |
| cold start, first screen read | adb | 10 | 2102.4 | 2131.0 |
| screenshot (first pass) | phonedriver | 50 | 19.4 | 27.8 |
| screenshot (first pass) | phone-harness | 50 | 251.3 | 312.0 |
| screenshot (first pass) | adb | 50 | 223.9 | 260.8 |

| op | adb / phonedriver (p50) | 95% CI | phone-harness / phonedriver (p50) | 95% CI |
|---|---|---|---|---|
| tap | 3.6x | 2.7 to 4.3 | 4.2x | 3.1 to 4.9 |
| tap, paced | 1.9x | 1.7 to 2.1 | 5.6x | 5.0 to 6.3 |
| screenshot | 44.3x | 35.9 to 50.5 | 52.6x | 41.6 to 59.1 |
| tap, device side | 6.4x | 4.2 to 15.0 | 7.9x | 5.0 to 19.3 |
| tap, then what changed | 3.9x | 3.7 to 4.1 | not supported |  |
| tree, Settings | 73.5x | 65.8 to 88.0 | 76.9x | 68.9 to 92.2 |
| tree, list | 247.0x | 204.5 to 268.2 | 257.4x | 212.5 to 279.6 |
| type 100 characters | 28.7x | 26.3 to 31.1 | 30.2x | 28.0 to 32.3 |
| cold start, first screen read | 2.3x | 2.2 to 2.3 | 2.5x | 2.4 to 2.6 |
| screenshot (first pass) | 11.5x | 11.0 to 14.7 | 12.9x | 12.5 to 16.3 |
