import SwiftUI
import UIKit
import UserNotifications

@main
final class AppDelegate: UIResponder, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        Log.event("launch", ["dark": UserDefaults.standard.bool(forKey: "dark")])
        if UserDefaults.standard.bool(forKey: "crashAtStart") {
            fatalError("crashAtStart")
        }
        Thread.sleep(forTimeInterval: UserDefaults.standard.double(forKey: "slowStart"))
        UNUserNotificationCenter.current().delegate = self
        return true
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        Log.event("notification", ["state": "shown"])
        return [.banner]
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse
    ) async {
        Log.event("notification", ["state": "opened"])
    }

    func application(
        _ application: UIApplication,
        configurationForConnecting connectingSceneSession: UISceneSession,
        options: UIScene.ConnectionOptions
    ) -> UISceneConfiguration {
        let config = UISceneConfiguration(name: nil, sessionRole: connectingSceneSession.role)
        config.delegateClass = SceneDelegate.self
        return config
    }
}

final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    private let model = AppModel()

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        let window = LoggingWindow(windowScene: scene)
        let host = UIHostingController(rootView: RootView().environmentObject(model))
        host.view.isMultipleTouchEnabled = true
        window.rootViewController = host
        window.makeKeyAndVisible()
        self.window = window
        if let name = UserDefaults.standard.string(forKey: "tab"), let extra = Extra(rawValue: name) {
            model.extra = extra
        } else if let name = UserDefaults.standard.string(forKey: "tab"), let tab = Tab(rawValue: name) {
            model.select(tab)
        }
        options.urlContexts.forEach { open($0.url) }
        for (name, phase) in [
            (UIResponder.keyboardWillShowNotification, "will_show"), (UIResponder.keyboardDidShowNotification, "did_show"),
            (UIResponder.keyboardWillHideNotification, "will_hide"), (UIResponder.keyboardDidHideNotification, "did_hide"),
        ] {
            NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { note in
                let frame = (note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect) ?? .zero
                Log.event("keyboard", ["phase": phase, "y": frame.minY])
            }
        }
    }

    func scene(_ scene: UIScene, openURLContexts contexts: Set<UIOpenURLContext>) {
        contexts.forEach { open($0.url) }
    }

    func sceneDidBecomeActive(_ scene: UIScene) {
        UIApplication.shared.isIdleTimerDisabled = true
        Log.event("lifecycle", ["state": "active"])
        Log.event("idle_timer", ["disabled": UIApplication.shared.isIdleTimerDisabled])
    }

    func sceneWillResignActive(_ scene: UIScene) {
        UIApplication.shared.isIdleTimerDisabled = false
        Log.event("lifecycle", ["state": "inactive"])
    }
    func sceneDidEnterBackground(_ scene: UIScene) { Log.event("lifecycle", ["state": "background"]) }
    func sceneWillEnterForeground(_ scene: UIScene) { Log.event("lifecycle", ["state": "foreground"]) }

    private func open(_ url: URL) {
        Log.event("url", ["url": url.absoluteString])
        // `putb://<id>`: the planted crash, a number too large for the parser traps.
        if let host = url.host, !host.isEmpty, host.allSatisfy(\.isNumber) {
            let id = Int64(host)!
            Log.event("product", ["id": id])
        }
        if url.host == "tab", let tab = Tab(rawValue: url.lastPathComponent) {
            model.select(tab)
        } else if url.host == "tab", let extra = Extra(rawValue: url.lastPathComponent), extra == .peer || extra == .net || extra == .l10n || extra == .register || extra == .nochange || extra == .storage {
            model.extra = extra
        }
    }
}

final class LoggingWindow: UIWindow {
    private var fingers: [ObjectIdentifier: Int] = [:]

    override func sendEvent(_ event: UIEvent) {
        if event.type == .touches, let touches = event.allTouches {
            for touch in touches where touch.phase != .stationary {
                let key = ObjectIdentifier(touch)
                let finger = fingers[key] ?? (0...).first { !fingers.values.contains($0) }!
                fingers[key] = finger
                let point = touch.location(in: self)
                Log.event("touch", [
                    "phase": Self.name(touch.phase),
                    "finger": finger,
                    "x": (point.x * 10).rounded() / 10,
                    "y": (point.y * 10).rounded() / 10,
                    "uptime": touch.timestamp,
                ])
                if touch.phase == .ended || touch.phase == .cancelled {
                    fingers[key] = nil
                }
            }
        }
        super.sendEvent(event)
    }

    private static func name(_ phase: UITouch.Phase) -> String {
        switch phase {
        case .began: return "began"
        case .moved: return "moved"
        case .ended: return "ended"
        case .cancelled: return "cancelled"
        default: return "other"
        }
    }
}
