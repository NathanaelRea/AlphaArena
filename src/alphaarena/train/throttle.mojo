"""Optional live pacing for local training. Each process yields between small batches."""
from std.ffi import external_call
from std.os import getenv
from alphaarena.data import now, read_text


struct TrainingPacer:
    var path: String
    var refresh: Float64
    var ratio: Float64

    def __init__(out self):
        self.path = getenv("AA_TRAIN_THROTTLE", "")
        self.refresh = 0
        self.ratio = 0

    def pace(mut self, started: Float64):
        if not self.path:
            return
        var end = now()
        if end >= self.refresh:
            self.refresh = end + 0.5
            self.ratio = 0
            try:
                var pct = atol(String(read_text(self.path).strip()))
                if 1 <= pct and pct < 100:
                    self.ratio = 100.0 / Float64(pct) - 1
            except:
                pass
        # Don't turn a slow batch or scheduler stall into a long pause.
        var delay = min(0.1, (end - started) * self.ratio)
        if delay > 0:
            _ = external_call["usleep", Int32](UInt32(delay * 1e6))
