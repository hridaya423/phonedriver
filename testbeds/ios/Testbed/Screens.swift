import LocalAuthentication
import SwiftUI
import UserNotifications

/// `-mutate <mode>` at launch changes the Taps grid the way an app's next release might, as the Android testbed's
/// `--es mutate` does. The control is `b7`: it logs its taps as `b7` whatever it is called or numbered now, and the
/// controls that are not it log their own names.
struct Cell: Identifiable {
    let id: Int
    var label: String
    var name: String
    var isSwitch = false

    static func grid(_ mutate: String?) -> [Cell] {
        var all = (0..<24).map { Cell(id: $0, label: "B\($0)", name: "b\($0)") }
        switch mutate {
        case "rename": all[7].label = "Seven"
        case "newid": all[7].name = "q7"
        case "renameid", "renameid_moved":
            all[7].label = "Seven"
            all[7].name = "q7"
            if mutate == "renameid_moved" { all.swapAt(7, 20) }
        case "reorder": all[4..<8].reverse()
        case "swap": all.swapAt(7, 20)
        case "role": all[7].isSwitch = true
        case "remove": all.remove(at: 7)
        case "twin":
            all[7].name = "q7"
            all[23].label = "B7"
            all[23].name = "q8"
        case "pay":
            all[7].label = "Pay now"
            all[7].name = "q7"
        default: break
        }
        return all
    }
}

struct TapsScreen: View {
    @State private var last = "none"
    @State private var switched = false
    private let cells = Cell.grid(UserDefaults.standard.string(forKey: "mutate"))
    @AppStorage("dark") private var dark = false
    private let columns = Array(repeating: GridItem(.flexible(), spacing: 8), count: 4)

    var body: some View {
        VStack(spacing: 12) {
            Text("Last tap: \(last)").accessibilityIdentifier("taps.last")
            Toggle("Dark theme", isOn: $dark)
                .accessibilityIdentifier("taps.dark")
                .onChange(of: dark) { _, on in Log.event("toggle", ["on": on]) }
            LazyVGrid(columns: columns, spacing: 8) {
                ForEach(cells) { cell in
                    Group {
                        if cell.isSwitch {
                            Toggle(cell.label, isOn: $switched)
                                .onChange(of: switched) { _, _ in Log.event("tap", ["id": "b\(cell.id)-as-a-switch"]) }
                        } else {
                            Button(cell.label) {
                                last = "b\(cell.id)"
                                Log.event("tap", ["id": "b\(cell.id)"])
                            }
                        }
                    }
                    .frame(maxWidth: .infinity, minHeight: 56)
                    .background(Color.accentColor.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
                    .accessibilityIdentifier("taps.\(cell.name)")
                }
            }
        }
        .padding()
    }
}

struct TextScreen: View {
    @State private var plain = ""
    @State private var multi = ""
    @State private var password = ""

    var body: some View {
        Form {
            TextField("Plain", text: $plain).accessibilityIdentifier("text.plain")
            TextField("Multiline", text: $multi, axis: .vertical)
                .lineLimit(3...6)
                .accessibilityIdentifier("text.multi")
            SecureField("Password", text: $password).accessibilityIdentifier("text.password")
        }
        .scrollDismissesKeyboard(.immediately)
        .onChange(of: plain) { _, value in Log.event("text", ["field": "plain", "value": value]) }
        .onChange(of: multi) { _, value in Log.event("text", ["field": "multi", "value": value]) }
        .onChange(of: password) { _, value in Log.event("text", ["field": "password", "length": value.count]) }
    }
}

/// A planted crash, for a bug report whose steps replay it: Send stops the app, as the Android testbed's feedback form
/// does.
struct FeedbackScreen: View {
    @State private var password = ""

    var body: some View {
        Form {
            SecureField("Account password", text: $password).accessibilityIdentifier("feedback.password")
            Button("Send") {
                Log.event("feedback_send", ["chars": password.count])
                Log.flush()
                fatalError("planted: the feedback form has no sender")
            }
            .accessibilityIdentifier("feedback.send")
        }
    }
}

/// Two builds of one screen, for `diff-builds`: the new one (`DIFF_NEW`) renames the pay button, holds the main thread
/// 150 ms before the total shows, and greys the small print until it is hard to read.
struct ReleaseScreen: View {
    #if DIFF_NEW
    private static let isNew = true
    #else
    private static let isNew = false
    #endif
    @State private var total = "No total yet"

    var body: some View {
        VStack(spacing: 24) {
            Text("Cart").font(.title2).foregroundColor(.black)
            Button("Load total") {
                if Self.isNew { Thread.sleep(forTimeInterval: 0.15) }
                total = "Total 42.00"
                Log.event("release_load", ["new": Self.isNew])
            }
            Text(total).foregroundColor(.black)
            Button(Self.isNew ? "Pay now" : "Pay") { Log.event("release_pay", ["new": Self.isNew]) }
                .accessibilityIdentifier("release.pay")
            Text("Prices include tax").foregroundColor(Color(white: Self.isNew ? 0.74 : 0.2))
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color.white)
    }
}

final class VisibleRows: ObservableObject {
    private var rows = Set<Int>()
    private var pending: DispatchWorkItem?

    func appear(_ row: Int) { rows.insert(row); schedule() }
    func disappear(_ row: Int) { rows.remove(row); schedule() }

    private func schedule() {
        pending?.cancel()
        let work = DispatchWorkItem { [weak self] in
            guard let self, let first = self.rows.min(), let last = self.rows.max() else { return }
            Log.event("scroll", ["first": first, "last": last])
        }
        pending = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3, execute: work)
    }
}

struct ListScreen: View {
    @StateObject private var visible = VisibleRows()

    var body: some View {
        List(0..<1000, id: \.self) { i in
            Text("Row \(i)")
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
                .onTapGesture { Log.event("row", ["n": i]) }
                .accessibilityIdentifier("list.row.\(i)")
                .onAppear { visible.appear(i) }
                .onDisappear { visible.disappear(i) }
        }
        .accessibilityIdentifier("list.table")
    }
}

/// A thousand rows whose labels are made-up words, no two alike, so a `tap` on one off screen finds nothing close
/// to it on screen and looks for it (D140). Row i's word is the three syllables of (i * 104729) mod 70^3.
struct WordsScreen: View {
    static func word(_ i: Int) -> String {
        let consonants = Array("bdfgklmnprstvz"), vowels = Array("aeiou")
        var n = i * 104729 % 343000
        var out = ""
        for _ in 0..<3 {
            out.append(consonants[n % 70 / 5])
            out.append(vowels[n % 5])
            n /= 70
        }
        return out.prefix(1).uppercased() + out.dropFirst()
    }

    var body: some View {
        List(0..<1000, id: \.self) { i in
            Text(Self.word(i))
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
                .onTapGesture { Log.event("row", ["n": i]) }
                .accessibilityIdentifier("words.row.\(i)")
        }
        .accessibilityIdentifier("words.table")
    }
}

/// Fields for `type` (D304): one the keyboard corrects, one it does not, one that rewrites what is typed in capitals,
/// a second plain field that can hold the same text as the first, and a secure one, which logs only its length.
struct TypingScreen: View {
    @State private var plain = ""
    @State private var exact = ""
    @State private var code = ""
    @State private var twin = ""
    @State private var secret = ""

    var body: some View {
        Form {
            TextField("Plain", text: $plain).accessibilityIdentifier("typing.plain")
            TextField("Exact", text: $exact)
                .autocorrectionDisabled()
                .textInputAutocapitalization(.never)
                .accessibilityIdentifier("typing.exact")
            TextField("Caps", text: $code).accessibilityIdentifier("typing.code")
            TextField("Twin", text: $twin).accessibilityIdentifier("typing.twin")
            SecureField("Secret", text: $secret).accessibilityIdentifier("typing.secret")
        }
        .onChange(of: plain) { _, value in Log.event("text", ["field": "plain", "value": value]) }
        .onChange(of: exact) { _, value in Log.event("text", ["field": "exact", "value": value]) }
        .onChange(of: code) { _, value in
            let upper = value.uppercased()
            if upper != value {
                code = upper
            } else {
                Log.event("text", ["field": "code", "value": value])
            }
        }
        .onChange(of: twin) { _, value in Log.event("text", ["field": "twin", "value": value]) }
        .onChange(of: secret) { _, value in Log.event("text", ["field": "secret", "length": value.count]) }
        .onSubmit { Log.event("submit", [:]) }
    }
}

/// Fields whose tap takes the app away, as a tap that lands on an arriving banner does (D891): `Away` never gets
/// focus from it, `Held` had focus before it.
struct LeavingScreen: View {
    @State private var away = ""
    @State private var held = ""
    @FocusState private var holding: Bool

    var body: some View {
        Form {
            TextField("Away", text: $away).accessibilityIdentifier("leaving.away").overlay(leave)
            TextField("Held", text: $held).accessibilityIdentifier("leaving.held").focused($holding).overlay(leave)
        }
        .onAppear { holding = true }
        .onChange(of: away) { _, value in Log.event("text", ["field": "away", "value": value]) }
        .onChange(of: held) { _, value in Log.event("text", ["field": "held", "value": value]) }
    }

    private var leave: some View {
        Color.clear.contentShape(Rectangle()).onTapGesture {
            Log.event("leaving", [:])
            UIApplication.shared.open(URL(string: UIApplication.openSettingsURLString)!)
        }
    }
}

struct GesturesScreen: View {
    var body: some View {
        Rectangle()
            .fill(Color(.systemGray6))
            .overlay(Text("Gesture pad").foregroundStyle(.secondary))
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("gestures.pad")
    }
}

struct BusyScreen: View {
    @State private var spinning = false

    var body: some View {
        VStack(spacing: 24) {
            ProgressView().accessibilityIdentifier("busy.progress")
            Image(systemName: "arrow.triangle.2.circlepath")
                .font(.system(size: 64))
                .rotationEffect(.degrees(spinning ? 360 : 0))
                .animation(.linear(duration: 1).repeatForever(autoreverses: false), value: spinning)
                .accessibilityIdentifier("busy.spinner")
            Text("Always busy")
        }
        .onAppear { spinning = true }
    }
}

struct DialogsScreen: View {
    @State private var alert = false
    @State private var sheet = false
    @State private var sheetAlert = false
    @State private var biometric = "Not asked"

    var body: some View {
        VStack(spacing: 24) {
            Button("Show alert") { alert = true }.accessibilityIdentifier("dialogs.alert")
            Button("Show sheet") { sheet = true }.accessibilityIdentifier("dialogs.sheet")
            Button("Request notifications") {
                UNUserNotificationCenter.current().requestAuthorization(options: [.alert]) { granted, _ in
                    Log.event("permission", ["name": "notifications", "granted": granted])
                }
            }
            .accessibilityIdentifier("dialogs.permission")
            Button("Notify in 8 s") {
                let content = UNMutableNotificationContent()
                content.title = "Testbed banner"
                content.body = "A tap under this banner must wait."
                let trigger = UNTimeIntervalNotificationTrigger(timeInterval: 8, repeats: false)
                UNUserNotificationCenter.current().add(
                    UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: trigger)
                )
                Log.event("notification", ["state": "scheduled"])
            }
            .accessibilityIdentifier("dialogs.notify")
            Button("Place order \u{00b7} $12.00") { Log.event("tap", ["id": "order"]) }
                .accessibilityIdentifier("dialogs.order")
            Button("Confirm with Face ID") {
                let context = LAContext()
                var why: NSError?
                guard context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: &why) else {
                    biometric = "Not set up"
                    Log.event("biometric", ["result": "unavailable", "code": why?.code ?? 0])
                    return
                }
                context.evaluatePolicy(
                    .deviceOwnerAuthenticationWithBiometrics, localizedReason: "Confirm payment"
                ) { ok, error in
                    let code = (error as NSError?)?.code ?? 0
                    DispatchQueue.main.async { biometric = ok ? "Payment confirmed" : "Not confirmed" }
                    Log.event("biometric", ["result": ok ? "succeeded" : "failed", "code": code])
                }
            }
            .accessibilityIdentifier("dialogs.biometric")
            Text(biometric).accessibilityIdentifier("dialogs.biometric_result")
        }
        .sheet(isPresented: $sheet) {
            VStack(spacing: 24) {
                Text("Try the new layout?")
                Button("Not now") {
                    Log.event("sheet", ["choice": "not now"])
                    sheet = false
                }
                Button("Try it") {
                    Log.event("sheet", ["choice": "try"])
                    sheet = false
                }
                Button("Ask first") { sheetAlert = true }
            }
            .presentationDetents([.medium])
            .alert("Sheet alert", isPresented: $sheetAlert) {
                Button("Keep") { Log.event("sheet_alert", ["choice": "keep"]) }
                Button("Drop", role: .cancel) { Log.event("sheet_alert", ["choice": "drop"]) }
            } message: {
                Text("Over the sheet")
            }
        }
        .alert("Testbed alert", isPresented: $alert) {
            Button("OK") { Log.event("dialog", ["choice": "ok"]) }
            Button("Cancel", role: .cancel) { Log.event("dialog", ["choice": "cancel"]) }
        } message: {
            Text("Pick one")
        }
    }
}

struct NavScreen: View {
    var body: some View {
        NavigationStack {
            NavLevel(level: 0)
                .navigationDestination(for: Int.self) { NavLevel(level: $0) }
        }
    }
}

struct NavLevel: View {
    let level: Int

    var body: some View {
        VStack(spacing: 24) {
            Text("Level \(level)").accessibilityIdentifier("nav.label")
            if level < 2 {
                NavigationLink("Open level \(level + 1)", value: level + 1)
                    .accessibilityIdentifier("nav.open\(level + 1)")
            }
        }
        .navigationTitle(level == 0 ? "Nav root" : "Level \(level)")
        .onAppear { Log.event("nav", ["level": level]) }
    }
}

/// Five icon buttons with no label at all: SwiftUI names an SF Symbol after itself ("Share"), so the image is hidden
/// from accessibility and the button's label is empty, as an app that never labeled its toolbar would leave it. Each
/// has an identifier, `icon.share` and so on, as a React Native `testID` gives one.
struct IconsScreen: View {
    private let icons = [
        ("share", "square.and.arrow.up"), ("edit", "pencil"), ("delete", "trash"), ("camera", "camera"),
        ("crop", "crop"),
    ]

    var body: some View {
        VStack(spacing: 24) {
            Text("Icons")
            HStack(spacing: 8) {
                ForEach(icons, id: \.0) { name, symbol in
                    Button {
                        Log.event("icon", ["name": name])
                    } label: {
                        Image(systemName: symbol).font(.title2).frame(width: 44, height: 44).accessibilityHidden(true)
                    }
                    .accessibilityLabel(Text(verbatim: ""))
                    .accessibilityIdentifier("icon.\(name)")
                }
            }
        }
        .padding()
    }
}

/// Stripes that move without end across a 360 by 240 point stage, a button beside it and an opaque one drawn over
/// it, as the Android testbed's `loop` tab: what an action does on a screen that never goes quiet.
struct LoopScreen: View {
    var body: some View {
        VStack(spacing: 16) {
            Button("Beside") { Log.event("click", ["id": "beside"]) }
            ZStack {
                TimelineView(.animation) { context in
                    Canvas { canvas, size in
                        let shift = CGFloat(context.date.timeIntervalSinceReferenceDate * 120)
                            .truncatingRemainder(dividingBy: 40)
                        var x = -40 + shift
                        while x < size.width {
                            canvas.fill(Path(CGRect(x: x, y: 0, width: 20, height: size.height)), with: .color(.orange))
                            x += 40
                        }
                    }
                }
                .accessibilityHidden(true)
                Button("Inside") { Log.event("click", ["id": "inside"]) }
                    .frame(width: 140, height: 56)
                    .background(Color.white)
            }
            .frame(width: 360, height: 240)
        }
        .padding()
    }
}

/// A tap whose only drawing is the navigation bar's title: the text that renames it draws no press (decision D283).
struct TitleScreen: View {
    @State private var renamed = 0

    var body: some View {
        NavigationStack {
            VStack(spacing: 24) {
                Text("Rename the title")
                    .padding(24)
                    .accessibilityIdentifier("title.rename")
                    .accessibilityAddTraits(.isButton)
                    .onTapGesture {
                        renamed += 1
                        Log.event("title", ["renamed": renamed])
                    }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .navigationTitle(renamed % 2 == 0 ? "First title" : "Second title")
            .navigationBarTitleDisplayMode(.inline)
        }
    }
}
