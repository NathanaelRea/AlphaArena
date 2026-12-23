# Universal Paperclips speed trials

The speed benchmark stops at 100% exploration. The target is **1:15:00**. Automated play is
ineligible for the human board. The simulation uses ideal timing and several automated controls.
See the [reproduction instructions](../../games/paperclips/README.md) and [source credits](../../games/paperclips/NOTICE.md).

The fastest learned finish across 4,096 additional seeds was **1:36:39.75**, 21:39.75 over target.
The specialist spent 52:46 in business, 16:01 on Earth and 27:52.75 in space. Replaying its
1,735 actions on seed 95652 reproduced the finish to the same 10 ms tick. The script was
30.42 seconds faster on its own best seed.

## How to read these results

On the 256 fresh test seeds, the robust forest had the fastest learned finish, **1:36:56.91**
on seed 91239. The adaptive forest had the best learned mean, **6,520.60 seconds** including
three timeouts. The script was still the most reliable. The fastest run and the best expected
time answer different questions. Wall times are from separate jobs on a shared machine.

The fastest learned replay on this panel spent 52:36 in business, 16:33.50 on Earth and 27:47.41 in space.
It took 1,785 decisions. These included 622 short waits, 8 orders to run probes and 21 one-minute
cruises. The complete recorded action sequence reproduced the same end tick.

## What changed

* The original learned record was 2:08:51.18 on the earlier 90000–90255 seed panel. The new
  simulator includes temporary quantum operations, key repeats, shorter single orders, persistent
  Earth unlocks and evolved fleet presets. The two records cannot isolate the effect of training.
* We screened computing schedules, purchase priorities, investment rules, Earth construction and
  allocation thresholds, and probe designs. [JJ's speedrun notes](https://www.speedrun.com/upc/guides/h3lqh)
  informed the processor-first candidate. Training on the 32 fastest of 96 scripted trajectories
  created the elite forest. The corrected and robust models added successive rounds of teacher
  labels on student states. The specialist trained separate classifiers for each phase.
  Mixed and adaptive include ship-level examples, with phase separation for adaptive.
* Holding the final scripted strategy fixed on validation seeds 0–127, switching from 10 to 30 Hz
  reduced mean time from 6,725.79 to 6,263.02 seconds. Both finished every game. The repeat setting
  affects manual production and quantum pulses.
* The 4,096-design microbenchmark scored 128 choices hierarchically in 14.57 µs on average, versus
  4,096 in 563.60 µs exhaustively. Hierarchical selection cost 3.59 simulated seconds on average.
  Each of 16 runs per method changed one design for 65 seconds before handing back to the script.
  These are local heuristic selection timings.

## Aggregate combat

Finish at exploration with aggregate combat. Deadline 21,600 seconds. Key repeat 30 Hz.

Test seeds 91000–91255. Lower mean simulated time wins. Unfinished games cost the full deadline. Finish rate breaks ties. Median and nearest-rank p90 cover finishes only.

Δ is the paired mean difference from `reference` with a 95% t interval. Negative means faster. Wall time covers the whole evaluation and does not affect rank.

| Policy | Mean (s) | Finished | Median (s) | p90 (s) | Δ (s) [95% CI] | Wall (s) |
|---|---:|---:|---:|---:|---:|---:|
| `reference` | 6,279.16 | 256/256 (100.0%) | 6,259.69 | 6,525.17 | 0.00 [0.00, 0.00] | 12.90 |
| `adaptive` | 6,520.60 | 253/256 (98.8%) | 6,313.16 | 6,577.02 | 241.44 [31.82, 451.06] | 22.41 |
| `specialist` | 6,635.93 | 251/256 (98.0%) | 6,318.85 | 6,591.22 | 356.77 [94.59, 618.95] | 24.46 |
| `mixed` | 6,876.82 | 247/256 (96.5%) | 6,335.61 | 6,625.70 | 597.66 [253.18, 942.14] | 17.83 |
| `robust` | 7,219.66 | 241/256 (94.1%) | 6,292.15 | 6,592.65 | 940.50 [498.39, 1,382.61] | 21.39 |
| `corrected` | 9,016.67 | 213/256 (83.2%) | 6,316.72 | 6,636.26 | 2,737.51 [2,035.04, 3,439.98] | 26.93 |
| `elite` | 10,917.77 | 180/256 (70.3%) | 6,335.39 | 6,679.09 | 4,638.61 [3,786.36, 5,490.87] | 23.14 |

## [Speedrun.com Any% Patch 2](https://www.speedrun.com/upc?h=any-patch-2&x=jdz8wx6d) · 2026-12-23 UTC

The board ranks real time from first input to 100% space exploration. We compare recorded in-game time (IGT) with the simulator clock. [Category rules](https://www.speedrun.com/api/v1/games/upc/categories) prohibit automation, so simulated runs are ineligible.

| Runner | Real time | Recorded IGT |
|---|---:|---:|
| [Christopho](https://www.speedrun.com/upc/runs/ydxglqjz) | 1:33:46 | 1:33:42 |
| [Esth](https://www.speedrun.com/upc/runs/znp0789m) | 1:34:09 | 1:31:16 |
| [Kragnir](https://www.speedrun.com/upc/runs/ywk52e9y) | 1:35:04 | 1:34:32 |

Fastest recorded IGT among [the 27 listed runs](https://www.speedrun.com/api/v1/leaderboards/46w334q1/category/jdz8wx6d?embed=players) was 1:27:32 by [speteman](https://www.speedrun.com/upc/runs/zn5g1q3z).

Ratios divide simulated time by recorded IGT. Values below 1 mean less time.

| Policy | Simulated best | Seed | vs leader IGT | vs fastest IGT | vs 1:15:00 goal | At goal |
|---|---:|---:|---:|---:|---:|---:|
| `reference` | 1:38:05.76 | 91100 | +263.76 s (1.047×) | +633.76 s (1.121×) | +1,385.76 s | 0 |
| `adaptive` | 1:37:37.54 | 91172 | +235.54 s (1.042×) | +605.54 s (1.115×) | +1,357.54 s | 0 |
| `specialist` | 1:39:20.42 | 91206 | +338.42 s (1.060×) | +708.42 s (1.135×) | +1,460.42 s | 0 |
| `mixed` | 1:38:03.64 | 91165 | +261.64 s (1.047×) | +631.64 s (1.120×) | +1,383.64 s | 0 |
| `robust` | 1:36:56.91 | 91239 | +194.91 s (1.035×) | +564.91 s (1.108×) | +1,316.91 s | 0 |
| `corrected` | 1:38:47.56 | 91020 | +305.56 s (1.054×) | +675.56 s (1.129×) | +1,427.56 s | 0 |
| `elite` | 1:39:01.48 | 91250 | +319.48 s (1.057×) | +689.48 s (1.131×) | +1,441.48 s | 0 |

## Additional speed attempts

All four policies ran on the same 4,096 additional seeds. Adaptive had the lowest learned mean and specialist had the fastest learned finish. More attempts give more chances to find a fast seed.

Finish at exploration with aggregate combat. Deadline 21,600 seconds. Key repeat 30 Hz.

Test seeds 92000–96095. Lower mean simulated time wins. Unfinished games cost the full deadline. Finish rate breaks ties. Median and nearest-rank p90 cover finishes only.

Δ is the paired mean difference from `reference` with a 95% t interval. Negative means faster. Wall time covers the whole evaluation and does not affect rank.

| Policy | Mean (s) | Finished | Median (s) | p90 (s) | Δ (s) [95% CI] | Wall (s) |
|---|---:|---:|---:|---:|---:|---:|
| `reference` | 6,315.96 | 4096/4096 (100.0%) | 6,295.27 | 6,592.95 | 0.00 [0.00, 0.00] | 130.73 |
| `adaptive` | 6,673.91 | 4002/4096 (97.7%) | 6,300.53 | 6,593.00 | 357.95 [287.14, 428.77] | 240.57 |
| `specialist` | 6,737.28 | 3988/4096 (97.4%) | 6,304.06 | 6,601.90 | 421.33 [345.08, 497.58] | 262.13 |
| `robust` | 7,312.51 | 3841/4096 (93.8%) | 6,301.89 | 6,615.70 | 996.55 [882.49, 1,110.62] | 279.23 |

Ratios divide simulated time by recorded IGT. Values below 1 mean less time.

| Policy | Simulated best | Seed | vs leader IGT | vs fastest IGT | vs 1:15:00 goal | At goal |
|---|---:|---:|---:|---:|---:|---:|
| `reference` | 1:36:09.33 | 93903 | +147.33 s (1.026×) | +517.33 s (1.099×) | +1,269.33 s | 0 |
| `adaptive` | 1:37:12.87 | 94606 | +210.87 s (1.038×) | +580.87 s (1.111×) | +1,332.87 s | 0 |
| `specialist` | 1:36:39.75 | 95652 | +177.75 s (1.032×) | +547.75 s (1.104×) | +1,299.75 s | 0 |
| `robust` | 1:37:32.76 | 93440 | +230.76 s (1.041×) | +600.76 s (1.114×) | +1,352.76 s | 0 |

## Ship-level combat

The specialist finished just once in this smaller sample. Adaptive and mixed trained on ship-level examples and each finished 14 times. This sensitivity limits how far the aggregate results generalize.

Finish at exploration with spatial combat. Deadline 21,600 seconds. Key repeat 30 Hz.

Test seeds 91000–91015. Lower mean simulated time wins. Unfinished games cost the full deadline. Finish rate breaks ties. Median and nearest-rank p90 cover finishes only.

Δ is the paired mean difference from `reference` with a 95% t interval. Negative means faster. Wall time covers the whole evaluation and does not affect rank.

| Policy | Mean (s) | Finished | Median (s) | p90 (s) | Δ (s) [95% CI] | Wall (s) |
|---|---:|---:|---:|---:|---:|---:|
| `reference` | 6,780.57 | 16/16 (100.0%) | 6,629.54 | 6,871.76 | 0.00 [0.00, 0.00] | 19.75 |
| `adaptive` | 8,652.94 | 14/16 (87.5%) | 6,695.34 | 6,876.09 | 1,872.37 [-891.07, 4,635.81] | 20.29 |
| `mixed` | 8,785.29 | 14/16 (87.5%) | 6,797.29 | 7,011.10 | 2,004.72 [-728.42, 4,737.86] | 17.91 |
| `specialist` | 20,942.71 | 1/16 (6.2%) | 11,083.28 | 11,083.28 | 14,162.13 [12,720.08, 15,604.18] | 97.77 |
| `robust` | 20,997.73 | 1/16 (6.2%) | 11,963.69 | 11,963.69 | 14,217.16 [12,879.05, 15,555.26] | 100.20 |

Ratios divide simulated time by recorded IGT. Values below 1 mean less time.

| Policy | Simulated best | Seed | vs leader IGT | vs fastest IGT | vs 1:15:00 goal | At goal |
|---|---:|---:|---:|---:|---:|---:|
| `reference` | 1:43:59.07 | 91010 | +617.07 s (1.110×) | +987.07 s (1.188×) | +1,739.07 s | 0 |
| `adaptive` | 1:46:30.25 | 91003 | +768.25 s (1.137×) | +1,138.25 s (1.217×) | +1,890.25 s | 0 |
| `mixed` | 1:47:38.53 | 91003 | +836.53 s (1.149×) | +1,206.53 s (1.230×) | +1,958.53 s | 0 |
| `specialist` | 3:04:43.28 | 91012 | +5,461.28 s (1.971×) | +5,831.28 s (2.110×) | +6,583.28 s | 0 |
| `robust` | 3:19:23.69 | 91002 | +6,341.69 s (2.128×) | +6,711.69 s (2.278×) | +7,463.69 s | 0 |

## Transformer trials

The transformer used width 128, three layers and eight attention heads. It trained for 40 epochs
on 58,101 elite decisions. PPO continued from that checkpoint for 128 updates and 2,727,413
steps, with four finishes in 512 training games. In a separate branch, retrained added 24,000
teacher labels on mistakes and ran 12 further epochs. Recovery added 32,000 more labels on
states reached by retrained and ran another 12 epochs. Evaluation uses greedy actions.

Finish at exploration with aggregate combat. Deadline 21,600 seconds. Key repeat 30 Hz.

Test seeds 91000–91031. Lower mean simulated time wins. Unfinished games cost the full deadline. Finish rate breaks ties. Median and nearest-rank p90 cover finishes only.

Δ is the paired mean difference from `reference` with a 95% t interval. Negative means faster. Wall time covers the whole evaluation and does not affect rank.

| Policy | Mean (s) | Finished | Median (s) | p90 (s) | Δ (s) [95% CI] | Wall (s) |
|---|---:|---:|---:|---:|---:|---:|
| `reference` | 6,243.00 | 32/32 (100.0%) | 6,233.34 | 6,418.29 | 0.00 [0.00, 0.00] | 1.51 |
| `adaptive` | 6,369.52 | 32/32 (100.0%) | 6,411.32 | 6,683.47 | 126.52 [33.74, 219.31] | 2.39 |
| `transformer` | 21,600.00 | 0/32 (0.0%) | — | — | 15,357.00 [15,302.83, 15,411.18] | 11.71 |
| `retrained` | 21,600.00 | 0/32 (0.0%) | — | — | 15,357.00 [15,302.83, 15,411.18] | 17.50 |
| `ppo` | 21,600.00 | 0/32 (0.0%) | — | — | 15,357.00 [15,302.83, 15,411.18] | 11.23 |
| `recovery` | 21,600.00 | 0/32 (0.0%) | — | — | 15,357.00 [15,302.83, 15,411.18] | 12.81 |

Ratios divide simulated time by recorded IGT. Values below 1 mean less time.

| Policy | Simulated best | Seed | vs leader IGT | vs fastest IGT | vs 1:15:00 goal | At goal |
|---|---:|---:|---:|---:|---:|---:|
| `reference` | 1:38:27.38 | 91010 | +285.38 s (1.051×) | +655.38 s (1.125×) | +1,407.38 s | 0 |
| `adaptive` | 1:39:03.24 | 91015 | +321.24 s (1.057×) | +691.24 s (1.132×) | +1,443.24 s | 0 |
| `transformer` | DNF | — | — | — | — | 0 |
| `retrained` | DNF | — | — | — | — | 0 |
| `ppo` | DNF | — | — | — | — | 0 |
| `recovery` | DNF | — | — | — | — | 0 |

### Furthest phase reached on the 32 seeds

| Policy | Business only | Earth only | Space without finishing | Finished |
|---|---:|---:|---:|---:|
| reference | 0 | 0 | 0 | 32 |
| adaptive | 0 | 0 | 0 | 32 |
| transformer | 24 | 8 | 0 | 0 |
| retrained | 0 | 4 | 28 | 0 |
| ppo | 15 | 17 | 0 | 0 |
| recovery | 0 | 2 | 30 | 0 |
