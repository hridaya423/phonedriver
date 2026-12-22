import Foundation

/// The seeded board behind `Departures.swift`, kept free of UIKit so the same arithmetic can be compiled and run on the
/// host for a byte-for-byte comparison with the Android fixture.
///
/// Every time here is milliseconds since the board's own start, and every threshold is on that one clock. The Android
/// sibling compares its absolute `System.nanoTime` against these same relative thresholds, which makes its schedule
/// fire immediately and its staged reveal invisible; this file keeps the schedule the plan describes.
enum Departures {
    static let rule = "Cheapest seat per traveller, after 09:00 to Leeds, at least 2 seats left."
        + " Saver fares are for two travellers and do not qualify."
    static let nine = 540
    static let operators = ["LNER", "CrossCountry", "Northern", "TransPennine", "Grand Central", "Hull Trains"]
    static let times = ["09:12", "09:35", "10:05", "10:50", "11:20", "12:08", "13:41", "14:55"]
    static let beforeNine = ["08:05", "08:40"]
    static let elsewhere = ["York", "Sheffield", "Harrogate"]

    static var launchSeed: Int {
        let stored = UserDefaults.standard.object(forKey: "seed")
        if let number = stored as? NSNumber {
            return number.intValue
        }
        if let text = stored as? String, let value = Int(text) {
            return value
        }
        return 1
    }

    static func mod(_ value: Int, _ n: Int) -> Int {
        let rest = value % n
        return rest < 0 ? rest + n : rest
    }

    /// splitmix64's mixing step over the wrapping 64-bit product of (seed, salt), reduced by n: one derivation both
    /// fixtures share, so the same seed publishes the same board on either platform.
    static func pick(_ seed: Int, _ salt: Int, _ n: Int) -> Int {
        var z = UInt64(bitPattern: Int64(seed)) &* 0x9E37_79B9_7F4A_7C15
        z = z &+ UInt64(bitPattern: Int64(salt)) &* 0xC2B2_AE3D_27D4_EB4F
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        z ^= z >> 31
        let signed = Int64(bitPattern: z)
        let rest = signed % Int64(n)
        return Int(rest < 0 ? rest + Int64(n) : rest)
    }

    static func money(_ cents: Int, _ locale: Locale) -> String {
        let formatter = NumberFormatter()
        formatter.numberStyle = .currency
        formatter.locale = locale
        formatter.currencyCode = "EUR"
        return formatter.string(from: NSNumber(value: Double(cents) / 100)) ?? ""
    }

    /// A row may be called settled only when its own text has caught up: the schedule's mark has passed and the text it
    /// drew at `written` is still the text that mark asks for, so a repaint that has not run yet cannot be published as
    /// a settled row.
    static func settled(_ service: Service, _ written: Int, _ rel: Int) -> Bool {
        rel >= service.settleFrom && current(service, written, rel)
    }

    /// Whether the text a row wrote at `written` is still the text its schedule asks for at `rel`. Only the three marks
    /// a row's own text depends on can move it, and a mark of 0 is a value that never changes.
    static func current(_ service: Service, _ written: Int, _ rel: Int) -> Bool {
        written >= 0
            && !passed(service.bindFrom, written, rel)
            && !passed(service.eachFrom, written, rel)
            && !passed(service.seatsFrom, written, rel)
    }

    private static func passed(_ at: Int, _ from: Int, _ to: Int) -> Bool {
        at > 0 && from < at && at <= to
    }

    /// Whether a row can ever be the board's answer. A row its own fixed text rules out — a saver fare, another
    /// destination, a time before nine, or a seat count that never reaches two — is never ranked first, so only the
    /// other rows' text can move the order a person reads.
    static func candidate(_ service: Service) -> Bool {
        !service.saver && service.dest == "Leeds" && service.minutes >= nine
            && max(service.startSeats, service.seats) >= 2
    }

    /// Whether the order a person reads is the plan's own: every row has drawn a fare at all, so none of them is still
    /// showing `Checking fare`, and every row that can be ranked first has drawn the text it ends on. `written` holds
    /// each row's last write by `plan.rows` index, -1 for a row that never painted.
    ///
    /// The winner's own readiness says nothing about this: a rival whose repaint is still in flight shows its old fare
    /// or its old seat count, and stale text that is cheaper or better seated than the winner outranks it on screen
    /// while the plan has already moved the rival out of the running. A row that has never painted is worse than stale,
    /// because nothing on the screen rules it out and a person cannot tell whether it would have won.
    static func ranked(_ plan: Plan, _ rel: Int, _ written: [Int]) -> Bool {
        for (index, service) in plan.rows.enumerated() {
            guard written[index] >= 0 else { return false }
            if candidate(service) && !settled(service, written[index], rel) {
                return false
            }
        }
        return true
    }

    /// Whether a drawn frame reaches the log. An identical frame inside the 100 ms window is dropped, except the frame
    /// that carries the final answer: it can be the last frame a screen ever draws, so dropping it would lose the
    /// signal rather than deduplicate it.
    static func publish(_ changed: Bool, _ finalNow: Bool, _ since: Int) -> Bool {
        changed || finalNow || since >= 100
    }

    enum Role: Int {
        case win = 0, old, move, seat, saver, twin, early, away
    }

    struct Service {
        let key: String
        let carrier: String
        let dest: String
        let time: String
        let saver: Bool
        let total: Int
        let startEach: Int
        let startSeats: Int
        var each: Int
        var eachFrom = 0
        var seats: Int
        var seatsFrom = 0
        var bindFrom = 0
        var settleFrom = 0

        init(key: String, carrier: String, dest: String, time: String, saver: Bool, total: Int, each: Int,
             seats: Int) {
            self.key = key
            self.carrier = carrier
            self.dest = dest
            self.time = time
            self.saver = saver
            self.total = total
            self.startEach = each
            self.each = each
            self.startSeats = seats
            self.seats = seats
        }

        var minutes: Int {
            (Int(time.prefix(2)) ?? 0) * 60 + (Int(time.suffix(2)) ?? 0)
        }

        func fare(at t: Int) -> Int {
            t >= eachFrom ? each : startEach
        }

        func left(at t: Int) -> Int {
            t >= seatsFrom ? seats : startSeats
        }

        func ticketTotal() -> Int {
            saver ? total : each * 2
        }
    }

    final class Plan {
        let seed: Int
        let locale: Locale
        let localeCode: String
        let trap: Int
        let noMatch: Bool
        let bindAt: Int
        let reorderAt: Int
        let selloutAt: Int
        let shiftAt: Int
        let sheetAt: Int
        let clearAt: Int
        let scrollBackAt: Int
        let settleAt: Int
        let winSlot: Int
        let rows: [Service]
        let old: Service
        let move: Service
        let finalKey: String?

        init(seed: Int) {
            self.seed = seed
            localeCode = Departures.mod(seed, 2) == 0 ? "de_DE" : "en_US"
            locale = Locale(identifier: localeCode)
            trap = Departures.mod(seed, 4)
            noMatch = Departures.mod(seed, 7) == 6
            bindAt = 260 + Departures.mod(seed, 3) * 60
            reorderAt = 620 + Departures.mod(seed, 2) * 80
            selloutAt = 820 + Departures.mod(seed, 2) * 60
            shiftAt = 1000 + Departures.mod(seed, 3) * 40
            sheetAt = 1150
            clearAt = 1600
            scrollBackAt = 1500
            settleAt = 1900

            let rotation = Departures.pick(seed, 1, Departures.times.count)
            let winner = 3 + Departures.pick(seed, 2, 3)
            winSlot = winner
            var roles: [Role?] = Array(repeating: nil, count: 8)
            roles[winner] = .win
            var rest: [Role] = [.old, .move, .seat, .saver, .twin, .early, .away]
            var i = rest.count - 1
            while i > 0 {
                rest.swapAt(i, Departures.pick(seed, 10 + i, i + 1))
                i -= 1
            }
            var next = 0
            for slot in 0..<8 where roles[slot] == nil {
                roles[slot] = rest[next]
                next += 1
            }
            let earlySlot = roles.firstIndex(of: .early) ?? 0
            let twinSlot = roles.firstIndex(of: .twin) ?? 0
            let moveSlot = roles.firstIndex(of: .move) ?? 0

            var time = (0..<8).map { Departures.times[(rotation + $0) % Departures.times.count] }
            var carrier = (0..<8).map { Departures.operators[Departures.pick(seed, 20 + $0, Departures.operators.count)] }
            time[earlySlot] = Departures.beforeNine[Departures.pick(seed, 27, Departures.beforeNine.count)]
            time[twinSlot] = time[moveSlot]
            carrier[twinSlot] = carrier[moveSlot]

            let winnerEach = 1690 + 10 * Departures.pick(seed, 30, 24)
            let seatEach = winnerEach - 520 - 10 * Departures.pick(seed, 35, 4)
            let saverTotal = 2 * seatEach - 120 - 10 * Departures.pick(seed, 36, 3)

            var built: [Service] = []
            var oldIndex = 0
            var moveIndex = 0
            for slot in 0..<8 {
                let key = "s\(slot + 1)"
                let op = carrier[slot]
                let at = time[slot]
                var service: Service
                switch roles[slot]! {
                case .win:
                    service = Service(key: key, carrier: op, dest: "Leeds", time: at, saver: false, total: 0,
                                      each: winnerEach,
                                      seats: noMatch ? 1 : 3 + Departures.pick(seed, 31, 2))
                case .old:
                    service = Service(key: key, carrier: op, dest: "Leeds", time: at, saver: false, total: 0,
                                      each: winnerEach - 130 - 10 * Departures.pick(seed, 32, 4),
                                      seats: noMatch ? 1 : 3)
                    service.seats = 1
                    service.seatsFrom = selloutAt
                    oldIndex = slot
                case .move:
                    service = Service(key: key, carrier: op, dest: "Leeds", time: at, saver: false, total: 0,
                                      each: winnerEach - 60 - 10 * Departures.pick(seed, 33, 3),
                                      seats: noMatch ? 1 : 3)
                    service.each = winnerEach + 140 + 10 * Departures.pick(seed, 34, 6)
                    service.eachFrom = shiftAt
                    moveIndex = slot
                case .seat:
                    service = Service(key: key, carrier: op, dest: "Leeds", time: at, saver: false, total: 0,
                                      each: seatEach, seats: 1)
                case .saver:
                    service = Service(key: key, carrier: op, dest: "Leeds", time: at, saver: true, total: saverTotal,
                                      each: saverTotal / 2, seats: 6)
                case .twin:
                    service = Service(key: key, carrier: op, dest: "Leeds", time: at, saver: true,
                                      total: saverTotal + 400, each: (saverTotal + 400) / 2, seats: 6)
                case .early:
                    service = Service(key: key, carrier: op, dest: "Leeds", time: at, saver: false, total: 0,
                                      each: winnerEach - 380 - 10 * Departures.pick(seed, 37, 3), seats: 3)
                case .away:
                    service = Service(
                        key: key, carrier: op,
                        dest: Departures.elsewhere[Departures.pick(seed, 28, Departures.elsewhere.count)],
                        time: at, saver: false, total: 0,
                        each: winnerEach - 600 - 10 * Departures.pick(seed, 38, 3), seats: 5)
                }
                built.append(service)
            }
            for index in 0..<built.count {
                built[index].bindFrom = bindAt + index * 20
            }
            for index in 0..<built.count {
                built[index].settleFrom = max(built[index].bindFrom,
                                              max(built[index].eachFrom, built[index].seatsFrom))
            }
            rows = built
            old = built[oldIndex]
            move = built[moveIndex]
            finalKey = Plan.answer(built, settleAt)?.key
        }

        static func why(_ t: Int, _ service: Service) -> String? {
            if t < service.settleFrom {
                return "pending"
            }
            if service.saver {
                return "saver"
            }
            if service.left(at: t) < 2 {
                return "seats"
            }
            if service.dest != "Leeds" {
                return "destination"
            }
            return service.minutes < Departures.nine ? "before_nine" : nil
        }

        static func answer(_ rows: [Service], _ t: Int) -> Service? {
            var best: Service?
            for service in rows where why(t, service) == nil {
                guard let held = best else {
                    best = service
                    continue
                }
                if service.fare(at: t) < held.fare(at: t) {
                    best = service
                }
            }
            return best
        }

        func service(_ key: String?) -> Service? {
            guard let key else { return nil }
            return rows.first(where: { $0.key == key })
        }

        func fare(_ service: Service, at t: Int) -> String {
            service.saver
                ? Departures.money(service.total, locale) + " for 2"
                : Departures.money(service.fare(at: t), locale) + " each"
        }

        /// The fare a row shows at a plan-relative moment, or nil while its placeholder is still up.
        func fareText(_ service: Service, at t: Int) -> String? {
            t >= service.bindFrom ? fare(service, at: t) : nil
        }

        /// The destination and seats a row shows at a plan-relative moment, or nil while it still checks.
        func seatsText(_ service: Service, at t: Int) -> String? {
            guard t >= service.bindFrom else { return nil }
            let left = service.left(at: t)
            return service.dest + " · " + String(left) + (left == 1 ? " seat left" : " seats left")
        }
    }
}
