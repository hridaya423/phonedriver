import SwiftUI
import UIKit

/// `-tab departures -seed <n>`: a seeded departures board whose answer changes after the screen is first readable.
///
/// The contract is the Android fixture's, with the same event names and fields so one scorer reads both. Two things
/// differ because the platforms do:
///
/// - The log is two files in Documents, `putb-dep.log` for the fixture's own words and `putb-dep-input.log` for the
///   input it received, standing in for `os_log` categories `PUTB` and `PUTBH`. A driver's tap and a person's are never
///   mixed into the fixture's own account, and neither clock is mixed into `putb.log`, whose events are host epoch.
/// - `t` is `mach_absolute_time` in milliseconds, the clock `UITouch.timestamp` reports, and a frame's `t` is when the
///   board's `draw(_:)` returned: the earliest its pixels can be up, never the moment the data was assigned.
struct DeparturesScreen: UIViewControllerRepresentable {
    func makeUIViewController(context: Context) -> UIViewController {
        DeparturesController(seed: Departures.launchSeed)
    }

    func updateUIViewController(_ controller: UIViewController, context: Context) {}
}

enum DeparturesLog {
    private static let queue = DispatchQueue(label: "dev.phonedriver.testbed.departures")
    private static let timebase: mach_timebase_info_data_t = {
        var info = mach_timebase_info_data_t()
        mach_timebase_info(&info)
        return info
    }()

    private static func opened(_ name: String) -> Int32 {
        let dir = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
        return open(dir.appendingPathComponent(name).path, O_WRONLY | O_APPEND | O_CREAT, 0o644)
    }

    private static let fixtureFD = opened("putb-dep.log")
    private static let inputFD = opened("putb-dep-input.log")

    static func clock() -> Int {
        Int(Double(mach_absolute_time()) * Double(timebase.numer) / Double(timebase.denom) / 1_000_000)
    }

    private static func emit(_ fd: Int32, _ name: String, _ fields: [String: Any], _ at: Int?) {
        var object = fields
        object["ev"] = name
        object["t"] = at ?? clock()
        guard var line = try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys]) else {
            return
        }
        line.append(0x0A)
        queue.async {
            line.withUnsafeBytes { _ = write(fd, $0.baseAddress, $0.count) }
        }
    }

    static func event(_ name: String, _ fields: [String: Any] = [:]) {
        emit(fixtureFD, name, fields, nil)
    }

    static func received(_ name: String, _ fields: [String: Any] = [:], at: Int? = nil) {
        emit(inputFD, name, fields, at)
    }
}

/// A recognizer that only notes the touch down and fails at once, so it never delays or cancels the control under it.
final class DeparturesTouch: UIGestureRecognizer {
    var began: ((UITouch) -> Void)?

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
        if let touch = touches.first {
            began?(touch)
        }
        state = .failed
    }
}

final class DeparturesBoard: UIScrollView {
    weak var host: DeparturesController?

    override func draw(_ rect: CGRect) {
        UIColor.systemBackground.setFill()
        UIRectFill(rect)
        host?.drawn()
    }
}

/// Painted pixels with no text node and no accessibility element, so the tree has a blank stretch where the board is.
final class DeparturesSpot: UIView {
    private let paint = UIColor(rgb: 0x86EFAC)
    private let ink = UIColor(rgb: 0x111827)

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = ink
        isAccessibilityElement = false
    }

    required init?(coder: NSCoder) { fatalError("not from a nib") }

    override func draw(_ rect: CGRect) {
        UIColor(rgb: 0x111827).setFill()
        UIRectFill(rect)
        let text = "LIVE BOARD · \(DeparturesLog.clock()) ms"
        text.draw(at: CGPoint(x: 10, y: 4), withAttributes: [
            .font: UIFont.systemFont(ofSize: 11), .foregroundColor: paint,
        ])
    }
}

final class DeparturesRow: UIView {
    let identity: String
    private let carrier = UILabel()
    private let fare = UILabel()
    private let seats = UILabel()
    private let details = UIButton(type: .system)
    var service: Departures.Service?
    /// The plan-relative moment this view last wrote its text, -1 before it has written one.
    private(set) var written = -1
    weak var host: DeparturesController?

    init(identity: String, host: DeparturesController) {
        self.identity = identity
        self.host = host
        super.init(frame: .zero)
        isAccessibilityElement = false
        for label in [carrier, fare, seats] {
            label.isUserInteractionEnabled = false
            addSubview(label)
        }
        carrier.font = .systemFont(ofSize: 16)
        fare.font = .systemFont(ofSize: 18)
        seats.font = .systemFont(ofSize: 12)
        carrier.textColor = .label
        fare.textColor = .label
        seats.textColor = .secondaryLabel
        details.setTitle("Details", for: .normal)
        details.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            self.host?.nested(self)
        }, for: .touchUpInside)
        addSubview(details)
        let probe = DeparturesTouch(target: nil, action: nil)
        probe.began = { [weak self] touch in
            guard let self else { return }
            self.host?.received("row", self.service?.key ?? "none", touch)
        }
        probe.cancelsTouchesInView = false
        probe.delaysTouchesBegan = false
        probe.delaysTouchesEnded = false
        addGestureRecognizer(probe)
    }

    required init?(coder: NSCoder) { fatalError("not from a nib") }

    var fareText: String { fare.text ?? "" }

    override func layoutSubviews() {
        super.layoutSubviews()
        let width = bounds.width
        carrier.frame = CGRect(x: 12, y: 6, width: width - 132, height: 20)
        fare.frame = CGRect(x: 12, y: 26, width: width - 132, height: 22)
        seats.frame = CGRect(x: 12, y: 50, width: width - 132, height: 16)
        details.frame = CGRect(x: width - 112, y: (bounds.height - 38) / 2, width: 100, height: 38)
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        super.touchesEnded(touches, with: event)
        host?.pick(service)
    }

    func refresh() {
        guard let service else { return }
        carrier.text = service.carrier + " · " + service.time
        let rel = host?.relative() ?? 0
        written = rel
        guard let plan = host?.plan, let price = plan.fareText(service, at: rel),
              let seatsText = plan.seatsText(service, at: rel) else {
            fare.text = "…"
            seats.text = "Checking fare"
            return
        }
        fare.text = price
        seats.text = seatsText
    }
}

final class DeparturesSheetController: UIViewController {
    let panel = UIView()
    private let dim = UIControl()
    private let keep = UIButton(type: .system)
    private var touched = false
    weak var host: DeparturesController?

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .clear
        dim.backgroundColor = UIColor.black.withAlphaComponent(0.4)
        dim.addAction(UIAction { [weak self] _ in self?.outside() }, for: .touchUpInside)
        view.addSubview(dim)

        panel.backgroundColor = UIColor(rgb: 0xE0E7FF)
        let title = UILabel()
        title.text = "Fares are being held"
        title.font = .systemFont(ofSize: 20)
        title.textColor = .black
        let body = UILabel()
        body.text = "Seats stay reserved for two minutes while the operator answers."
        body.font = .systemFont(ofSize: 14)
        body.numberOfLines = 0
        body.textColor = .black
        keep.setTitle("Keep looking", for: .normal)
        keep.addAction(UIAction { [weak self] _ in self?.dismiss(how: "keep") }, for: .touchUpInside)
        for sub in [title, body, keep] {
            panel.addSubview(sub)
        }
        title.frame = CGRect(x: 16, y: 16, width: 300, height: 24)
        body.frame = CGRect(x: 16, y: 48, width: 300, height: 40)
        keep.frame = CGRect(x: 16, y: 92, width: 160, height: 40)
        view.addSubview(panel)
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let size = view.bounds.size
        dim.frame = view.bounds
        let height: CGFloat = 148
        panel.frame = CGRect(x: 0, y: size.height - height, width: size.width, height: height)
    }

    private func outside() {
        guard !touched else { return }
        touched = true
        DeparturesLog.received("dep_in", ["a": "outside", "recv": "sheet", "key": NSNull()])
        dismiss(animated: false)
        host?.sheetClosed()
    }

    private func dismiss(how: String) {
        DeparturesLog.event("dep_sheet", ["state": how])
        dismiss(animated: false)
        host?.sheetClosed()
    }
}

final class DeparturesController: UIViewController {
    let plan: Departures.Plan
    private let t0 = DeparturesLog.clock()
    private let titleLabel = UILabel()
    private let ruleLabel = UILabel()
    private let search = UITextField()
    private let spinRow = UIView()
    private let spinner = UIActivityIndicatorView(style: .medium)
    private let spot = DeparturesSpot(frame: .zero)
    private let list = DeparturesBoard()
    private let content = UIView()
    private let earlierRow = UIView()
    private let earlierButton = UIButton(type: .system)
    private var rows: [DeparturesRow] = []
    private var order: [Departures.Service]
    private var sheet: DeparturesSheetController?
    private var keyboardTop: CGFloat?
    private var earlierEnabled = false
    private var lastState = ""
    private var lastFrameAt = -1_000
    private var finalEmitted = false
    private var ticker: CADisplayLink?

    init(seed: Int) {
        plan = Departures.Plan(seed: seed)
        order = plan.rows
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError("not from a nib") }

    deinit {
        ticker?.invalidate()
        NotificationCenter.default.removeObserver(self)
    }

    func relative() -> Int {
        DeparturesLog.clock() - t0
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground

        titleLabel.text = "Departures"
        titleLabel.font = .systemFont(ofSize: 22)
        ruleLabel.text = Departures.rule
        ruleLabel.font = .systemFont(ofSize: 12)
        ruleLabel.numberOfLines = 2
        search.placeholder = "Search stations"
        search.font = .systemFont(ofSize: 14)
        search.borderStyle = .roundedRect
        spinner.isAccessibilityElement = false
        spinner.hidesWhenStopped = false
        spinner.startAnimating()

        earlierButton.setTitle("Show earlier trains", for: .normal)
        earlierButton.isEnabled = false
        earlierRow.addSubview(earlierButton)
        let probe = DeparturesTouch(target: nil, action: nil)
        probe.began = { [weak self] touch in self?.received("earlier", "earlier", touch) }
        probe.cancelsTouchesInView = false
        probe.delaysTouchesBegan = false
        probe.delaysTouchesEnded = false
        earlierRow.addGestureRecognizer(probe)
        earlierRow.addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(earlierTapped)))

        for sub in [titleLabel, ruleLabel, search, spinRow, spot, list, earlierRow] {
            view.addSubview(sub)
        }
        spinRow.addSubview(spinner)
        list.host = self
        list.addSubview(content)
        list.alwaysBounceVertical = true

        for index in 0..<8 {
            let row = DeparturesRow(identity: "v\(index + 1)", host: self)
            rows.append(row)
            content.addSubview(row)
        }

        NotificationCenter.default.addObserver(
            self, selector: #selector(keyboardChanged(_:)), name: UIResponder.keyboardWillChangeFrameNotification,
            object: nil)

        for index in 0..<rows.count {
            bind(rows[index], order[index])
        }

        DeparturesLog.event("dep_plan", planEvent())
        schedule()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        guard ticker == nil else { return }
        let link = CADisplayLink(target: self, selector: #selector(tick(_:)))
        link.add(to: .main, forMode: .common)
        ticker = link
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        ticker?.invalidate()
        ticker = nil
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let width = view.bounds.width
        let height = view.bounds.height
        var y: CGFloat = 0
        titleLabel.frame = CGRect(x: 12, y: y + 6, width: width - 24, height: 28)
        y += 34
        ruleLabel.frame = CGRect(x: 12, y: y, width: width - 24, height: 34)
        y += 34
        search.frame = CGRect(x: 12, y: y, width: width - 24, height: 34)
        y += 38
        spinRow.frame = CGRect(x: 0, y: y, width: width, height: 26)
        spinner.center = CGPoint(x: width / 2, y: 13)
        y += 26
        spot.frame = CGRect(x: 0, y: y, width: width, height: 24)
        y += 24
        list.frame = CGRect(x: 0, y: y, width: width, height: max(0, height - 50 - y))
        earlierRow.frame = CGRect(x: 0, y: height - 50, width: width, height: 50)
        earlierButton.frame = CGRect(x: (width - 240) / 2, y: 4, width: 240, height: 42)
        content.frame = CGRect(x: 0, y: 0, width: width, height: 92 * CGFloat(rows.count))
        for (index, row) in rows.enumerated() {
            row.frame = CGRect(x: 0, y: 92 * CGFloat(index), width: width, height: 92)
        }
        list.contentSize = content.frame.size
        list.setNeedsDisplay()
    }

    @objc private func tick(_ link: CADisplayLink) {
        if DeparturesLog.clock() - lastFrameAt >= 100 {
            list.setNeedsDisplay()
        }
    }

    @objc private func keyboardChanged(_ note: Notification) {
        guard let frame = (note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect) else { return }
        keyboardTop = frame.minY
        list.setNeedsDisplay()
    }

    @objc private func earlierTapped() {
        DeparturesLog.event("dep_pick", pickFields("earlier", earlierEnabled ? "earlier" : "disabled"))
    }

    private func bind(_ row: DeparturesRow, _ service: Departures.Service) {
        row.service = service
        row.refresh()
        DeparturesLog.event("dep_bind", ["view": row.identity, "key": service.key])
        list.setNeedsDisplay()
    }

    private func planEvent() -> [String: Any] {
        let sched: [String: Any] = [
            "bind": plan.bindAt,
            "reorder": plan.reorderAt,
            "sellout": plan.selloutAt,
            "shift": plan.shiftAt,
            "sheet": plan.trap == 2 ? plan.sheetAt : -1,
            "focus": plan.trap == 3 ? plan.sheetAt : -1,
            "clear": plan.trap == 2 || plan.trap == 3 ? plan.clearAt : -1,
            "scroll_back": plan.trap == 1 ? plan.scrollBackAt : -1,
            "settle": plan.settleAt,
        ]
        let out: [[String: Any]] = plan.rows.map { service in
            [
                "key": service.key,
                "operator": service.carrier,
                "dest": service.dest,
                "time": service.time,
                "saver": service.saver,
                "seats": service.seats,
                "each": service.each,
                "total": service.ticketTotal(),
                "why": Departures.Plan.why(plan.settleAt, service) ?? NSNull(),
            ]
        }
        return [
            "seed": plan.seed,
            "t0": t0,
            "rule": Departures.rule,
            "locale": plan.localeCode,
            "trap": plan.trap,
            "no_match": plan.noMatch,
            "n": plan.rows.count,
            "final": plan.finalKey ?? NSNull(),
            "schedule": sched,
            "rows": out,
        ]
    }

    private func at(_ ms: Int, _ work: @escaping () -> Void) {
        let left = max(0, t0 + ms - DeparturesLog.clock())
        DispatchQueue.main.asyncAfter(deadline: .now() + Double(left) / 1000, execute: work)
    }

    private func schedule() {
        for index in 0..<rows.count {
            let row = rows[index]
            at(plan.bindAt + index * 20) { [weak self] in
                row.refresh()
                self?.list.setNeedsDisplay()
            }
        }
        at(plan.selloutAt) { [weak self] in
            guard let self else { return }
            self.rowOf(self.plan.old.key)?.refresh()
            DeparturesLog.event("dep_sellout", ["key": self.plan.old.key, "seats": self.plan.old.seats])
            self.list.setNeedsDisplay()
        }
        at(plan.shiftAt) { [weak self] in
            guard let self else { return }
            self.rowOf(self.plan.move.key)?.refresh()
            DeparturesLog.event("dep_shift", ["key": self.plan.move.key, "each": self.plan.move.each])
            self.list.setNeedsDisplay()
        }
        at(plan.reorderAt) { [weak self] in
            guard let self else { return }
            let with = self.plan.winSlot - 2
            self.order.swapAt(with, self.plan.winSlot)
            for index in 0..<self.rows.count {
                self.bind(self.rows[index], self.order[index])
            }
            DeparturesLog.event("dep_reorder", ["at": self.plan.winSlot, "with": with])
            self.list.setNeedsDisplay()
        }
        if plan.trap == 1 {
            at(plan.reorderAt) { [weak self] in
                guard let self else { return }
                let bottom = max(0, self.list.contentSize.height - self.list.bounds.height)
                self.list.setContentOffset(CGPoint(x: 0, y: bottom), animated: false)
                DeparturesLog.event("dep_scroll", ["to": "bottom"])
            }
            at(plan.scrollBackAt) { [weak self] in
                guard let self else { return }
                self.list.setContentOffset(.zero, animated: false)
                DeparturesLog.event("dep_scroll", ["to": "top"])
            }
        }
        if plan.trap == 2 {
            at(plan.sheetAt) { [weak self] in self?.showSheet() }
        }
        if plan.trap == 3 {
            at(plan.sheetAt) { [weak self] in
                guard let self else { return }
                self.search.becomeFirstResponder()
                DeparturesLog.event("dep_ime", ["state": "up"])
                self.list.setNeedsDisplay()
            }
        }
        if plan.trap == 2 || plan.trap == 3 {
            at(plan.clearAt) { [weak self] in
                guard let self else { return }
                if self.sheet != nil {
                    self.hideSheet("clear")
                }
                if self.search.isFirstResponder {
                    self.search.resignFirstResponder()
                    DeparturesLog.event("dep_ime", ["state": "down"])
                    self.list.setNeedsDisplay()
                }
            }
        }
        at(plan.settleAt) { [weak self] in
            guard let self else { return }
            self.reveal()
            self.earlierEnabled = true
            self.earlierButton.isEnabled = true
            self.list.setNeedsDisplay()
            DeparturesLog.event("dep_ready")
        }
    }

    private func showSheet() {
        let controller = DeparturesSheetController()
        controller.host = self
        controller.modalPresentationStyle = .overFullScreen
        controller.modalTransitionStyle = .crossDissolve
        sheet = controller
        present(controller, animated: false)
        DeparturesLog.event("dep_sheet", ["state": "shown"])
        list.setNeedsDisplay()
    }

    private func hideSheet(_ how: String) {
        sheet?.dismiss(animated: false)
        DeparturesLog.event("dep_sheet", ["state": how])
        sheet = nil
        list.setNeedsDisplay()
    }

    func sheetClosed() {
        sheet = nil
        list.setNeedsDisplay()
    }

    private func rowOf(_ key: String) -> DeparturesRow? {
        rows.first(where: { $0.service?.key == key })
    }

    private func windowBox(_ row: DeparturesRow) -> CGRect {
        guard let window = view.window else { return .zero }
        return row.convert(row.bounds, to: window)
    }

    private func viewport() -> CGRect {
        guard let window = view.window else { return .zero }
        var port = list.convert(list.bounds, to: window)
        if let keyboardTop {
            port.size.height = max(0, min(port.maxY, keyboardTop) - port.minY)
        }
        return port
    }

    private func covered(_ row: DeparturesRow) -> Bool {
        guard let sheet, sheet.viewIfLoaded?.window != nil else { return false }
        guard let window = view.window else { return true }
        let panel = sheet.panel.convert(sheet.panel.bounds, to: window)
        return windowBox(row).maxY > panel.minY
    }

    private func shown(_ row: DeparturesRow) -> Bool {
        guard view.window != nil else { return false }
        return viewport().contains(windowBox(row)) && !covered(row)
    }

    private func rowSettled(_ row: DeparturesRow, _ rel: Int) -> Bool {
        guard let service = row.service else { return false }
        return Departures.settled(service, row.written, rel)
    }

    /// Each row's last write by `plan.rows` index, -1 for a view that never painted, so a placeholder can never be
    /// read as a final value and a view rebound by the reorder reports the text it draws now.
    private func written() -> [Int] {
        var at = [Int](repeating: -1, count: plan.rows.count)
        for row in rows {
            guard let service = row.service,
                  let index = plan.rows.firstIndex(where: { $0.key == service.key }) else { continue }
            at[index] = row.written
        }
        return at
    }

    private func qualified(_ rel: Int) -> String {
        guard let key = plan.finalKey, let row = rowOf(key), row.service != nil, rowSettled(row, rel) else {
            return "none"
        }
        return shown(row) ? key : "none"
    }

    private func eligibleNow() -> String? {
        Departures.Plan.answer(plan.rows, relative())?.key
    }

    private func reveal() {
        guard let key = plan.finalKey, let row = rowOf(key), !shown(row) else { return }
        let box = row.convert(row.bounds, to: list)
        list.setContentOffset(CGPoint(x: 0, y: max(0, box.minY - 6)), animated: false)
        DeparturesLog.event("dep_scroll", ["to": "answer"])
    }

    private func pickFields(_ key: String, _ why: String?) -> [String: Any] {
        let ok = why == nil
        return [
            "key": key,
            "ok": ok,
            "why": why ?? NSNull(),
            "eligible_now": eligibleNow() ?? NSNull(),
            "final": plan.finalKey ?? NSNull(),
            "final_ok": ok && plan.finalKey != nil && key == plan.finalKey,
        ]
    }

    func pick(_ service: Departures.Service?) {
        guard let service else {
            DeparturesLog.event("dep_pick", pickFields("none", "none"))
            return
        }
        DeparturesLog.event("dep_pick", pickFields(service.key, Departures.Plan.why(relative(), service)))
    }

    func nested(_ row: DeparturesRow) {
        DeparturesLog.event("dep_pick", pickFields(row.service?.key ?? "none", "nested"))
    }

    func received(_ recv: String, _ key: String?, _ touch: UITouch?) {
        var fields: [String: Any] = ["a": "down", "recv": recv, "key": key ?? NSNull()]
        guard let touch, let window = view.window else {
            DeparturesLog.received("dep_in", fields)
            return
        }
        let point = touch.location(in: window)
        fields["x"] = Int(point.x.rounded())
        fields["y"] = Int(point.y.rounded())
        DeparturesLog.received("dep_in", fields, at: Int((touch.timestamp * 1000).rounded()))
    }

    func drawn() {
        let t = DeparturesLog.clock()
        let rel = t - t0
        let qual = qualified(rel)
        var fields: [[String: Any]] = []
        var state = qual + "|"
        state += sheet == nil ? "0" : "1"
        for row in rows {
            let box = windowBox(row)
            let visible = shown(row)
            let key = row.service?.key ?? "none"
            let settled = rowSettled(row, rel)
            let left = row.service?.left(at: rel) ?? 0
            fields.append([
                "key": key,
                "view": row.identity,
                "l": Int(box.minX),
                "top": Int(box.minY),
                "r": Int(box.maxX),
                "b": Int(box.maxY),
                "visible": visible,
                "settled": settled,
                "fare": row.fareText,
                "left": left,
            ])
            state += ";\(key)\(Int(box.minY))\(visible)\(settled)\(row.fareText)"
        }
        let finalNow = !finalEmitted && rel >= plan.settleAt && sheet == nil && !search.isFirstResponder
            && (plan.finalKey == nil || plan.finalKey == qual)
            && Departures.ranked(plan, rel, written())
        guard Departures.publish(state != lastState, finalNow, t - lastFrameAt) else { return }
        lastState = state
        lastFrameAt = t
        DeparturesLog.event("dep_frame", [
            "qual": qual,
            "cover": sheet == nil ? "none" : "sheet",
            "ime": false,
            "rows": fields,
        ])
        guard finalNow else { return }
        finalEmitted = true
        DeparturesLog.event("dep_final", [
            "eligible": plan.finalKey ?? NSNull(),
            "n": plan.rows.count,
            "qual": qual,
            "rows": fields,
        ])
    }
}

extension UIColor {
    convenience init(rgb: Int) {
        self.init(
            red: CGFloat((rgb >> 16) & 0xFF) / 255, green: CGFloat((rgb >> 8) & 0xFF) / 255,
            blue: CGFloat(rgb & 0xFF) / 255, alpha: 1)
    }
}
