def draw(mut state: UInt64, limit: Int) -> Int:
    state += UInt64(0x9E3779B97F4A7C15)
    var value = state
    value = (value ^ (value >> 30)) * UInt64(0xBF58476D1CE4E5B9)
    value = (value ^ (value >> 27)) * UInt64(0x94D049BB133111EB)
    return Int((value ^ (value >> 31)) % UInt64(limit))
