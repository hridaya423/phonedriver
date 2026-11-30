package dev.phonedriver.testbed.rn

import android.util.Log
import com.facebook.react.ReactPackage
import com.facebook.react.bridge.NativeModule
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReactContextBaseJavaModule
import com.facebook.react.bridge.ReactMethod
import com.facebook.react.uimanager.ViewManager

class PutbModule(context: ReactApplicationContext) : ReactContextBaseJavaModule(context) {
  override fun getName() = "Putb"

  @ReactMethod
  fun log(json: String) {
    Log.i("PUTB", json)
  }
}

class PutbPackage : ReactPackage {
  override fun createNativeModules(context: ReactApplicationContext): List<NativeModule> =
      listOf(PutbModule(context))

  override fun createViewManagers(context: ReactApplicationContext): List<ViewManager<*, *>> =
      emptyList()
}
