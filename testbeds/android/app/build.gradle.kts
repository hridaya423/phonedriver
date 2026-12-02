plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

val generation = (project.findProperty("gen") ?: "1").toString()
val diffNew = providers.gradleProperty("diffNew").isPresent

android {
    namespace = "dev.phonedriver.testbed"
    compileSdk = 37

    defaultConfig {
        applicationId = "dev.phonedriver.testbed"
        minSdk = 26
        targetSdk = 37
        versionCode = 1
        versionName = if (diffNew) "2" else "1"
        resValue("string", "gen", generation)
        buildConfigField("boolean", "DIFF_NEW", diffNew.toString())
    }

    buildFeatures {
        buildConfig = true
        resValues = true
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    implementation("com.google.zxing:core:3.5.3")
    implementation("androidx.recyclerview:recyclerview:1.4.0")
    implementation("com.google.android.material:material:1.13.0")
    implementation("androidx.fragment:fragment:1.8.9")
    implementation(platform("androidx.compose:compose-bom:2025.10.01"))
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.foundation:foundation")
    implementation("androidx.activity:activity-compose:1.11.0")
}
