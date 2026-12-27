| op | tool | n | p50 ms | p95 ms |
|---|---|---|---|---|
| tap | phonedriver | 50 | 5.3 | 9.4 |
| tap | phone-harness | 50 | 24.5 | 33.5 |
| tap | adb | 50 | 23.3 | 37.1 |
| tap, paced | phonedriver | 50 | 20.6 | 52.0 |
| tap, paced | phone-harness | 50 | 72.7 | 129.5 |
| tap, paced | adb | 50 | 29.4 | 42.4 |
| screenshot | phonedriver | 50 | 4.0 | 6.1 |
| screenshot | phone-harness | 50 | 128.3 | 146.9 |
| screenshot | adb | 50 | 109.5 | 119.8 |
| tap, device side | phonedriver | 50 | 2.7 | 9.9 |
| tap, device side | phone-harness | 50 | 23.0 | 73.9 |
| tap, device side | adb | 50 | 20.3 | 32.5 |
| tap, then what changed | phonedriver | 50 | 302.3 | 456.7 |
| tap, then what changed | adb | 50 | 2125.8 | 2338.0 |
| tree, Settings | phonedriver | 50 | 15.0 | 86.5 |
| tree, Settings | phone-harness | 50 | 2026.2 | 2121.8 |
| tree, Settings | adb | 50 | 1981.9 | 2030.3 |
| tree, Settings | phonedriver, unchanged screen | 50 | 9.7 | 25.9 |
| tree, Settings | phonedriver, settled | 50 | 8.6 | 44.5 |
| tree, list | phonedriver | 50 | 10.2 | 14.8 |
| tree, list | phone-harness | 50 | 1998.0 | 2076.3 |
| tree, list | adb | 50 | 1961.1 | 1995.4 |
| tree, list | phonedriver, unchanged screen | 50 | 7.4 | 12.9 |
| tree, list | phonedriver, settled | 50 | 9.0 | 18.7 |
| type 100 characters | phonedriver | 50 | 127.2 | 190.5 |
| type 100 characters | phone-harness | 50 | 6673.9 | 7116.8 |
| type 100 characters | adb | 50 | 6607.2 | 7141.3 |
| type 100 characters | phonedriver, mixed Unicode | 50 | 72.1 | 133.3 |
| cold start, first screen read | phonedriver | 10 | 705.3 | 909.6 |
| cold start, first screen read | phone-harness | 10 | 2148.1 | 2215.5 |
| cold start, first screen read | adb | 10 | 2009.0 | 2034.9 |

| op | adb / phonedriver (p50) | 95% CI | phone-harness / phonedriver (p50) | 95% CI |
|---|---|---|---|---|
| tap | 4.4x | 3.9 to 4.9 | 4.6x | 4.0 to 5.1 |
| tap, paced | 1.4x | 1.0 to 2.9 | 3.5x | 2.6 to 7.1 |
| screenshot | 27.3x | 24.8 to 28.7 | 32.0x | 29.1 to 34.0 |
| tap, device side | 7.6x | 5.2 to 9.9 | 8.6x | 5.9 to 11.3 |
| tap, then what changed | 7.0x | 5.8 to 7.1 | not supported |  |
| tree, Settings | 132.4x | 103.0 to 170.4 | 135.3x | 105.1 to 173.9 |
| tree, list | 191.6x | 177.7 to 215.6 | 195.2x | 181.1 to 219.3 |
| type 100 characters | 51.9x | 50.4 to 54.1 | 52.5x | 50.9 to 54.7 |
| cold start, first screen read | 2.8x | 2.8 to 3.0 | 3.0x | 3.0 to 3.2 |
