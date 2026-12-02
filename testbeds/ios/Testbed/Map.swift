import CoreLocation
import SwiftUI

final class Places: NSObject, ObservableObject, CLLocationManagerDelegate {
    @Published var text = "Waiting for a location"
    private let manager = CLLocationManager()

    override init() {
        super.init()
        manager.delegate = self
        manager.desiredAccuracy = kCLLocationAccuracyBest
        manager.requestWhenInUseAuthorization()
        manager.startUpdatingLocation()
    }

    func locationManager(_ manager: CLLocationManager, didUpdateLocations locations: [CLLocation]) {
        guard let place = locations.last else { return }
        let lat = place.coordinate.latitude
        let lon = place.coordinate.longitude
        Log.event("location", ["lat": lat, "lon": lon])
        text = String(format: "Location: %.5f,%.5f", lat, lon)
    }

    deinit { manager.stopUpdatingLocation() }
}

/// The place the device says it is at, logged as {"ev":"location","lat":...,"lon":...}.
struct MapScreen: View {
    @StateObject private var places = Places()

    var body: some View {
        Text(places.text).font(.title3).padding()
    }
}
