import SwiftUI

enum Tab: String, CaseIterable, Identifiable {
    case taps, text, list, gestures, busy, secure, dialogs, web, nav

    var id: String { rawValue }
    var title: String { rawValue.capitalized }

    var icon: String {
        switch self {
        case .taps: return "hand.tap"
        case .text: return "character.cursor.ibeam"
        case .list: return "list.bullet"
        case .gestures: return "hand.draw"
        case .busy: return "hourglass"
        case .secure: return "lock"
        case .dialogs: return "exclamationmark.bubble"
        case .web: return "globe"
        case .nav: return "arrow.turn.down.right"
        }
    }
}

/// Screens with no tab, opened with `-tab <name>` at launch.
enum Extra: String {
    case pickers, form, icons, loop, deep, sheets, title, words, typing, composer, composerquiet, accessory, accessoryplain, numpad, numpadalone, peer, rows, net, map, l10n, register, nochange, feedback, storage, release, perf, drain, drawn, faint, leaving, overlay, offers, departures

    @ViewBuilder var screen: some View {
        switch self {
        case .pickers: PickersScreen()
        case .form: FormScreen()
        case .icons: IconsScreen()
        case .loop: LoopScreen()
        case .deep: DeepScreen()
        case .sheets: SheetsScreen()
        case .title: TitleScreen()
        case .words: WordsScreen()
        case .typing: TypingScreen()
        case .composer: ComposerScreen(quiet: false)
        case .composerquiet: ComposerScreen(quiet: true)
        case .accessory: AccessoryScreen(plain: false)
        case .accessoryplain: AccessoryScreen(plain: true)
        case .numpad, .numpadalone: NumberPadScreen()
        case .peer: PeerScreen()
        case .rows: RowsScreen()
        case .net: NetScreen()
        case .map: MapScreen()
        case .l10n: L10nScreen()
        case .register: RegisterScreen()
        case .nochange: NoChangeScreen()
        case .feedback: FeedbackScreen()
        case .storage: StorageScreen()
        case .release: ReleaseScreen()
        case .perf: PerfScreen()
        case .drain: DrainScreen()
        case .drawn: DrawnScreen()
        case .faint: FaintScreen()
        case .leaving: LeavingScreen()
        case .overlay: OverlayScreen()
        case .offers: OffersScreen()
        case .departures: DeparturesScreen()
        }
    }
}

final class AppModel: ObservableObject {
    @Published private(set) var tab: Tab = .taps
    @Published var extra: Extra?

    func select(_ tab: Tab) {
        self.tab = tab
        Log.event("tab", ["name": tab.rawValue])
    }
}

struct RootView: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        VStack(spacing: 0) {
            if let extra = model.extra {
                extra.screen.frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                screen.frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            if model.extra != .numpadalone {
                Divider()
                TabBar()
            }
        }
    }

    @ViewBuilder private var screen: some View {
        switch model.tab {
        case .taps: TapsScreen()
        case .text: TextScreen()
        case .list: ListScreen()
        case .gestures: GesturesScreen()
        case .busy: BusyScreen()
        case .secure: SecureScreen()
        case .dialogs: DialogsScreen()
        case .web: WebScreen()
        case .nav: NavScreen()
        }
    }
}

// Nine tabs do not fit a system TabView on a phone; it would move five of them behind "More".
struct TabBar: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        HStack(spacing: 0) {
            ForEach(Tab.allCases) { tab in
                Button {
                    model.select(tab)
                } label: {
                    VStack(spacing: 2) {
                        Image(systemName: tab.icon).font(.system(size: 17))
                        Text(tab.title).font(.system(size: 9))
                    }
                    .frame(maxWidth: .infinity, minHeight: 44)
                    .foregroundStyle(model.tab == tab ? Color.accentColor : Color.secondary)
                }
                .accessibilityIdentifier("tab.\(tab.rawValue)")
                .accessibilityLabel(tab.title)
                .accessibilityAddTraits(model.tab == tab ? .isSelected : [])
            }
        }
        .padding(.top, 4)
        .background(.bar)
    }
}
