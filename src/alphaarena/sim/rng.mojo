def draw(mut state: UInt64, limit: Int) -> Int:
    state += UInt64(0x9E3779B97F4A7C15)
    var value = state
    value = (value ^ (value >> 30)) * UInt64(0xBF58476D1CE4E5B9)
    value = (value ^ (value >> 27)) * UInt64(0x94D049BB133111EB)
    return Int((value ^ (value >> 31)) % UInt64(limit))


def mix(hash: UInt64, value: Int) -> UInt64:
    """One step of the hash behind the toy games' state and observation keys."""
    var z = (hash ^ UInt64(value)) * UInt64(0x00000100000001B3)
    z = (z ^ (z >> 30)) * UInt64(0xBF58476D1CE4E5B9)
    return z ^ (z >> 27)
