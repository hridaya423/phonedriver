import Foundation

/// The board's final signal, held to the board it publishes: a rival whose repaint has not run must keep `dep_final`
/// from naming an order the drawn text contradicts, on a match as well as on a no-match board, and the frame that
/// carries the answer must survive the duplicate window.
///
/// Every board is built from one production `Departures.Plan` per seed and read only through the production
/// `fareText`, `seatsText`, `settled`, `candidate` and `ranked`, so no arithmetic is transcribed here. `readable`
/// rebuilds the answer a person ranks from the strings those writes drew, which is what the gate has to agree with.
/// Six boards per seed: one where every row repainted at the mark its text ends on, three where the sold-out rival's
/// or the shifting rival's repaint is missing, one where the sold-out rival never painted, and one where every row was
/// last written at its bind mark. `settled(winner)` is the winner-only test `qualified` publishes on: it is true on
/// every stale board the gate now refuses, and that is the gap this check closes. The frame rule is checked on its
/// own, because the board can reach its final state on a frame the duplicate window is there to drop.
@main
struct DeparturesCheck {
    static let from = 0
    static let to = 13
    static let uptime = 3_456_000_000
    static let scenarios = ["final", "old_stale", "move_stale", "both_stale", "unpainted", "bind_only"]

    static var fails: [String] = []
    static var published = 0
    static var refused = 0
    static var winnerOnly = 0
    static var misread = 0

    static func main() {
        for seed in from...to {
            boards(Departures.Plan(seed: seed))
        }
        clock()
        frames()
        anchors()
        print("seeds \(from) to \(to), \(scenarios.count) boards each: \((to - from + 1) * scenarios.count)")
        print("published: \(published) of the \(to - from + 1) ordinary boards plus "
            + "\(published - (to - from + 1)) no-match boards; refused: \(refused)"
            + "; of those, the winner-only test passed: \(winnerOnly)"
            + "; boards whose drawn text names a different row: \(misread)")
        print("failures: \(fails.count)")
        for failure in fails.prefix(20) {
            print("  \(failure)")
        }
        exit(fails.isEmpty ? 0 : 1)
    }

    /// The six boards of one seed, each judged by what it drew: a board may be published only when the row a person
    /// ranks off the drawn strings is the plan's answer, and the ordinary board must still be published.
    static func boards(_ plan: Departures.Plan) {
        let answer = plan.finalKey ?? "-"
        let settles = key(Departures.Plan.answer(plan.rows, plan.settleAt))
        check(answer == settles,
              "seed \(plan.seed): the plan's answer at settle is \(settles), finalKey is \(answer)")
        let winner = index(plan, plan.finalKey)
        for scenario in scenarios {
            let at = written(plan, scenario)
            let ranked = Departures.ranked(plan, plan.settleAt, at)
            let reads = readable(plan, at)
            let right = reads == answer
            let winnerReady = winner >= 0
                && Departures.settled(plan.rows[winner], at[winner], plan.settleAt)
            let tag = "seed \(plan.seed) \(scenario)"
            check(!ranked || right,
                  tag + ": published while the drawn board reads \(reads) and the plan says \(answer)")
            if !right {
                misread += 1
            }
            if scenario == "final" {
                published += 1
                check(ranked, tag + ": the ordinary board does not publish")
                continue
            }
            if scenario == "unpainted" {
                check(!ranked, tag + ": published while a rival has never drawn a price")
            }
            if plan.finalKey != nil {
                check(!ranked, tag + ": published while a rival is not showing the text it ends on")
                if winnerReady {
                    winnerOnly += 1
                }
            }
            if ranked {
                published += 1
            } else {
                refused += 1
            }
        }
    }

    /// The plan's own clock. Every mark in the plan is relative to the board's start and the gate takes nothing but
    /// that, so the same board reads the same on a machine up for forty days: a fresh board opens with every row still
    /// checking, nothing qualifies, a write made at rel 0 never reads as settled however late it is read, and the same
    /// functions handed an uptime-sized `rel` are already at their final answer.
    static func clock() {
        var opened = 0
        var collapsed = 0
        for seed in from...to {
            let plan = Departures.Plan(seed: seed)
            check(placeholders(plan, 0) == plan.rows.count,
                  "seed \(seed): \(placeholders(plan, 0)) of \(plan.rows.count) rows are still checking at rel 0")
            check(key(Departures.Plan.answer(plan.rows, 0)) == "-",
                  "seed \(seed): \(key(Departures.Plan.answer(plan.rows, 0))) qualifies at rel 0")
            for service in plan.rows {
                check(!Departures.settled(service, 0, uptime),
                      "row \(service.key): the placeholder it wrote at rel 0 reads as settled at rel \(uptime)")
            }
            opened += 1
            let atUptime = key(Departures.Plan.answer(plan.rows, uptime))
            check(atUptime == (plan.finalKey ?? "-"),
                  "seed \(seed): the same functions at rel \(uptime) say \(atUptime), the plan says \(plan.finalKey ?? "-")")
            check(placeholders(plan, uptime) == 0, "seed \(seed): a row is still checking at rel \(uptime)")
            check(Departures.ranked(plan, uptime, written(plan, "final")),
                  "seed \(seed): the ordinary board does not publish at rel \(uptime)")
            collapsed += 1
        }
        let plan = Departures.Plan(seed: from)
        let marks = plan.rows.map { $0.bindFrom }
        print("clock: plans are relative, boards open at rel 0: \(opened)"
            + ", boards already final at rel \(uptime): \(collapsed)"
            + ", bind marks span \(marks.min() ?? 0) to \(marks.max() ?? 0) ms before the settle point \(plan.settleAt)")
    }

    /// The frame rule the final answer depends on. An identical frame inside the 100 ms window is dropped, except the
    /// one that carries the final answer: a screen can stop drawing right after it, so dropping that frame loses the
    /// signal instead of deduplicating it.
    static func frames() {
        check(Departures.publish(false, true, 40), "the final frame 40 ms after the last one is dropped")
        check(Departures.publish(false, true, 0), "the final frame at the same millisecond is dropped as a duplicate")
        check(Departures.publish(true, false, 0), "a changed frame is dropped")
        check(!Departures.publish(false, false, 40), "an identical frame inside the window is published")
        check(Departures.publish(false, false, 100), "an identical frame at the window's edge is still dropped")
    }

    /// The write times one board is built from: the mark each row's text ends on, or one rival's last repaint held back
    /// so its old fare or old seat count is what the board shows.
    static func written(_ plan: Departures.Plan, _ scenario: String) -> [Int] {
        plan.rows.map { service in
            let soldOut = service.seatsFrom > 0
            let shifted = service.eachFrom > 0
            switch scenario {
            case "old_stale":
                return soldOut ? service.bindFrom : service.settleFrom
            case "move_stale":
                return shifted ? service.bindFrom : service.settleFrom
            case "both_stale":
                return soldOut || shifted ? service.bindFrom : service.settleFrom
            case "bind_only":
                return service.bindFrom
            case "unpainted":
                return soldOut ? -1 : service.settleFrom
            default:
                return service.settleFrom
            }
        }
    }

    /// The row a person ranks first from the strings the board drew, or "-" when nothing reads as qualifying.
    static func readable(_ plan: Departures.Plan, _ at: [Int]) -> String {
        var best = "-"
        var cheapest = 0
        for (index, service) in plan.rows.enumerated() {
            guard let fare = plan.fareText(service, at: at[index]),
                  let seats = plan.seatsText(service, at: at[index]) else { continue }
            if fare.hasSuffix(" for 2") {
                continue
            }
            if !seats.hasPrefix("Leeds · ") || left(seats) < 2 || service.minutes < Departures.nine {
                continue
            }
            let each = cents(fare)
            if best == "-" || each < cheapest {
                best = service.key
                cheapest = each
            }
        }
        return best
    }

    static func placeholders(_ plan: Departures.Plan, _ rel: Int) -> Int {
        plan.rows.filter { plan.fareText($0, at: rel) == nil }.count
    }

    static func index(_ plan: Departures.Plan, _ key: String?) -> Int {
        guard let key else { return -1 }
        return plan.rows.firstIndex(where: { $0.key == key }) ?? -1
    }

    static func cents(_ fare: String) -> Int {
        var body = ""
        for character in fare {
            if character.isNumber {
                body.append(character)
            } else if character == "." || character == "," {
                body.append(".")
            }
        }
        return Int(((Double(body) ?? 0) * 100).rounded())
    }

    static func left(_ seats: String) -> Int {
        guard let dot = seats.firstIndex(of: "·") else { return 0 }
        var digits = ""
        for character in seats[dot...] {
            if character.isNumber {
                digits.append(character)
            } else if !digits.isEmpty {
                break
            }
        }
        return Int(digits) ?? 0
    }

    static func key(_ service: Departures.Service?) -> String {
        service?.key ?? "-"
    }

    static func check(_ held: Bool, _ failure: String) {
        if !held {
            fails.append(failure)
        }
    }

    /// The board both platforms have agreed on since the seed derivation was shared: if this arithmetic drifts, the
    /// two fixtures no longer publish the same answer for the same seed.
    static func anchors() {
        let first = Departures.Plan(seed: 0)
        let second = Departures.Plan(seed: 1)
        let one = first.rows.first(where: { $0.key == first.finalKey })
        let two = second.rows.first(where: { $0.key == second.finalKey })
        check(first.finalKey == "s6", "seed 0 winner is \(first.finalKey ?? "-")")
        check(one?.carrier == "TransPennine", "seed 0 operator is \(one?.carrier ?? "-")")
        check(one?.time == "10:50", "seed 0 time is \(one?.time ?? "-")")
        check(one.map { $0.fare(at: first.settleAt) } == 1840, "seed 0 price is \(one?.fare(at: first.settleAt) ?? 0)")
        check(second.finalKey == "s4", "seed 1 winner is \(second.finalKey ?? "-")")
        check(two?.carrier == "CrossCountry", "seed 1 operator is \(two?.carrier ?? "-")")
        check(two?.time == "14:55", "seed 1 time is \(two?.time ?? "-")")
        check(two.map { $0.fare(at: second.settleAt) } == 1890, "seed 1 price is \(two?.fare(at: second.settleAt) ?? 0)")
    }
}
