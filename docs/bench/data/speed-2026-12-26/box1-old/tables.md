| op | tool | n | p50 ms | p95 ms |
|---|---|---|---|---|
| tap | phonedriver | 50 | 3.7 | 7.1 |
| tap | phone-harness | 50 | 18.5 | 23.3 |
| tap | adb | 50 | 19.0 | 23.0 |
| tap, paced | phonedriver | 50 | 39.1 | 59.7 |
| tap, paced | phone-harness | 50 | 78.5 | 98.0 |
| tap, paced | adb | 50 | 26.8 | 37.0 |
| screenshot | phonedriver | 50 | 4.5 | 6.5 |
| screenshot | phone-harness | 50 | 138.4 | 152.1 |
| screenshot | adb | 50 | 112.5 | 122.3 |
| tap, device side | phonedriver | 50 | 4.4 | 31.6 |
| tap, device side | phone-harness | 50 | 28.7 | 107.1 |
| tap, device side | adb | 50 | 25.0 | 34.8 |
| tap, then what changed | phonedriver | 50 | 586.6 | 798.0 |
| tap, then what changed | adb | 50 | 2115.9 | 2177.3 |
| tree, Settings | phonedriver | 50 | 22.1 | 38.9 |
| tree, Settings | phone-harness | 50 | 2064.6 | 2122.6 |
| tree, Settings | adb | 50 | 1982.7 | 2008.5 |
| tree, Settings | phonedriver, unchanged screen | 50 | 18.4 | 36.8 |
| tree, Settings | phonedriver, settled | 50 | 16.3 | 38.1 |
| tree, list | phonedriver | 50 | 18.2 | 25.5 |
| tree, list | phone-harness | 50 | 2034.5 | 2164.2 |
| tree, list | adb | 50 | 1965.9 | 2027.8 |
| tree, list | phonedriver, unchanged screen | 50 | 11.6 | 28.9 |
| tree, list | phonedriver, settled | 50 | 17.0 | 26.8 |
| type 100 characters | phonedriver | 50 | 129.7 | 137.6 |
| type 100 characters | phone-harness | 50 | 6665.1 | 6737.4 |
| type 100 characters | adb | 50 | 6664.2 | 6674.1 |
| type 100 characters | phonedriver, mixed Unicode | 50 | 68.9 | 132.6 |
| cold start, first screen read | phonedriver | 10 | 791.8 | 847.9 |
| cold start, first screen read | phone-harness | 10 | 2190.5 | 2229.5 |
| cold start, first screen read | adb | 10 | 2010.1 | 2112.4 |

| op | adb / phonedriver (p50) | 95% CI | phone-harness / phonedriver (p50) | 95% CI |
|---|---|---|---|---|
| tap | 5.2x | 4.8 to 5.7 | 5.0x | 4.6 to 5.6 |
| tap, paced | 0.7x | 0.6 to 0.8 | 2.0x | 1.7 to 2.2 |
| screenshot | 25.1x | 22.6 to 26.7 | 30.8x | 27.9 to 33.0 |
| tap, device side | 5.7x | 4.1 to 7.0 | 6.5x | 4.8 to 8.3 |
| tap, then what changed | 3.6x | 3.5 to 3.6 | not supported |  |
| tree, Settings | 89.8x | 70.4 to 119.1 | 93.5x | 73.1 to 123.8 |
| tree, list | 108.2x | 96.3 to 138.5 | 112.0x | 100.1 to 143.6 |
| type 100 characters | 51.4x | 50.9 to 52.5 | 51.4x | 50.9 to 52.5 |
| cold start, first screen read | 2.5x | 2.5 to 2.7 | 2.8x | 2.7 to 3.0 |
