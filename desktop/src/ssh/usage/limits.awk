# Only numbers at the requested paths may leave this process. In particular,
# a quoted field name in a conversation or in another object means nothing.
# No classes such as [:xdigit:]: the mawk of Ubuntu 18.04 and Debian 10 has none.
function space() { sub(/^[ \r\n\t]+/, "", rest) }

function take(s) {
    space()
    if (substr(rest, 1, 1) != s) return 0
    rest = substr(rest, 2)
    return 1
}

function string_value(   s) {
    space()
    if (!match(rest, /^"([^"\\]|\\(["\\\/bfnrt]|u[0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f]))*"/)) exit
    s = substr(rest, 2, RLENGTH - 2)
    rest = substr(rest, RLENGTH + 1)
    return s
}

function value(path, depth,    key, s) {
    if (depth > 32) exit
    space()
    if (take("{")) {
        object[path] = 1
        if (take("}")) return
        do {
            key = string_value()
            if (!take(":")) exit
            # A key cannot supply a path of its own.
            if (key !~ /^[a-zA-Z0-9_]+$/) key = "?"
            value(path "." key, depth + 1)
        } while (take(","))
        if (!take("}")) exit
    } else if (take("[")) {
        if (take("]")) return
        do { value(path "[]", depth + 1) } while (take(","))
        if (!take("]")) exit
    } else if (substr(rest, 1, 1) == "\"") {
        s = string_value()
        if (path == ".result.rateLimits.limitId" && s != "codex") other = 1
    } else {
        if (!match(rest, /^(true|false|null|-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?)/)) exit
        s = substr(rest, 1, RLENGTH)
        rest = substr(rest, RLENGTH + 1)
        if (s ~ /^[-0-9]/ && length(s) <= 24) number[path] = s
    }
}

function window_at(path,   p, t, m) {
    if (claude) {
        p = number[path ".used_percentage"]
        t = number[path ".resets_at"]
    } else {
        p = number[path ".usedPercent"]
        t = number[path ".resetsAt"]
        m = number[path ".windowDurationMins"]
    }
    if (!length(p) || p + 0 < 0 || p + 0 > 100 || t !~ /^[0-9]+$/ || length(t) > 11 ||
        (!claude && m != 300 && m != 10080)) return claude ? "- -" : "- - -"
    found = 1
    return claude ? p " " t : p " " t " " m
}

{ if (length(rest) + length($0) > 65536) too_long = 1
  if (!too_long) rest = rest $0 "\n" }
END {
    if (too_long) exit
    value("", 0)
    space()
    if (rest != "" || !object[""]) exit
    if (claude) {
        a = window_at(".rate_limits.five_hour")
        b = window_at(".rate_limits.seven_day")
        if (found) print a, b
    } else if (object[".error"] && ".id" in number) {
        if (number[".id"] == 0 || number[".id"] == 1) print "X"
    } else if (object[".result"] && ".id" in number) {
        if (number[".id"] == 0) print "I"
        if (number[".id"] != 1) exit
        base = ".result.rateLimitsByLimitId.codex"
        if (!object[base]) {
            if (other) exit
            base = ".result.rateLimits"
        }
        print "D", window_at(base ".primary"), window_at(base ".secondary")
    }
}
