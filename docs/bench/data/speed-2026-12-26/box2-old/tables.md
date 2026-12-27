| op | tool | n | p50 ms | p95 ms |
|---|---|---|---|---|
| tap | phonedriver | 50 | 3.7 | 7.1 |
| tap | phone-harness | 50 | 19.2 | 24.7 |
| tap | adb | 50 | 18.4 | 23.2 |
| tap, paced | phonedriver | 50 | 27.9 | 44.2 |
| tap, paced | phone-harness | 50 | 55.7 | 110.3 |
| tap, paced | adb | 50 | 20.0 | 31.3 |
| screenshot | phonedriver | 50 | 3.6 | 5.9 |
| screenshot | phone-harness | 50 | 120.1 | 134.2 |
| screenshot | adb | 50 | 103.0 | 114.3 |
| tap, device side | phonedriver | 50 | 3.8 | 35.5 |
| tap, device side | phone-harness | 50 | 23.1 | 72.7 |
| tap, device side | adb | 50 | 22.7 | 29.0 |
| tap, then what changed | phonedriver | 50 | 589.3 | 667.5 |
| tap, then what changed | adb | 50 | 2152.0 | 2247.2 |
| tree, Settings | phonedriver | 50 | 26.8 | 58.5 |
| tree, Settings | phone-harness | 50 | 2056.5 | 2273.8 |
| tree, Settings | adb | 50 | 2009.2 | 2057.1 |
| tree, Settings | phonedriver, unchanged screen | 50 | 17.3 | 77.9 |
| tree, Settings | phonedriver, settled | 50 | 14.8 | 80.8 |
| tree, list | phonedriver | 50 | 9.3 | 17.6 |
| tree, list | phone-harness | 50 | 1995.6 | 2221.8 |
| tree, list | adb | 50 | 1975.7 | 2101.3 |
| tree, list | phonedriver, unchanged screen | 50 | 7.7 | 14.1 |
| tree, list | phonedriver, settled | 50 | 6.7 | 11.9 |
| type 100 characters | phonedriver | 50 | 129.5 | 176.9 |
| type 100 characters | phone-harness | 50 | 6663.5 | 7350.3 |
| type 100 characters | adb | 50 | 6660.4 | 7473.2 |
| type 100 characters | phonedriver, mixed Unicode | 50 | 70.0 | 192.2 |
| cold start, first screen read | phonedriver | 10 | 629.4 | 711.0 |
| cold start, first screen read | phone-harness | 10 | 2085.2 | 2121.0 |
| cold start, first screen read | adb | 10 | 1964.6 | 2131.0 |

| op | adb / phonedriver (p50) | 95% CI | phone-harness / phonedriver (p50) | 95% CI |
|---|---|---|---|---|
| tap | 4.9x | 4.4 to 5.6 | 5.2x | 4.5 to 5.8 |
| tap, paced | 0.7x | 0.6 to 0.8 | 2.0x | 1.7 to 2.4 |
| screenshot | 28.3x | 25.1 to 30.8 | 33.0x | 29.3 to 36.2 |
| tap, device side | 6.0x | 4.0 to 9.3 | 6.1x | 4.2 to 9.8 |
| tap, then what changed | 3.7x | 3.6 to 3.7 | not supported |  |
| tree, Settings | 74.8x | 66.8 to 86.3 | 76.6x | 68.3 to 88.3 |
| tree, list | 213.4x | 200.4 to 236.6 | 215.6x | 202.4 to 240.4 |
| type 100 characters | 51.4x | 50.5 to 52.5 | 51.4x | 50.5 to 52.8 |
| cold start, first screen read | 3.1x | 2.9 to 3.3 | 3.3x | 3.1 to 3.5 |
