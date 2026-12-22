plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

val runNumber: Int = (System.getenv("GITHUB_RUN_NUMBER") ?: "0").toIntOrNull() ?: 0
val versionCodeBase: Int = (System.getenv("VERSION_CODE_BASE") ?: "1200").toIntOrNull() ?: 1200
val versionPatchBase: Int = (System.getenv("VERSION_PATCH_BASE") ?: "18").toIntOrNull() ?: 18

val keystorePath: String = System.getenv("KEYSTORE_PATH") ?: "release.keystore"
val keystoreFile = file(keystorePath)
val keystorePassword: String? = System.getenv("KEYSTORE_PASSWORD")
val keyAliasValue: String? = System.getenv("KEY_ALIAS")
val keyPasswordValue: String? = System.getenv("KEY_PASSWORD")
val hasKeystore: Boolean =
    keystoreFile.exists() &&
        !keystorePassword.isNullOrBlank() &&
        !keyAliasValue.isNullOrBlank() &&
        !keyPasswordValue.isNullOrBlank()

android {
    namespace = "com.azalea.app"
    compileSdk = 35

    defaultConfig {
        applicationId = "com.azalea.app"
        minSdk = 26
        targetSdk = 28
        versionCode = versionCodeBase + runNumber
        versionName = if (runNumber > 0) "0.1.${versionPatchBase + runNumber}" else "0.1.$versionPatchBase"
        ndk { abiFilters += listOf("arm64-v8a") }   // HP 64-bit saja; armeabi-v7a dibuang supaya APK lebih kecil
    }

    signingConfigs {
        if (hasKeystore) {
            create("releaseSign") {
                storeFile = keystoreFile
                storePassword = keystorePassword
                keyAlias = keyAliasValue
                keyPassword = keyPasswordValue
                storeType = "pkcs12"
            }
        }
    }

    buildTypes {
        debug {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
            if (hasKeystore) {
                signingConfig = signingConfigs.getByName("releaseSign")
            }
        }
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
            if (hasKeystore) {
                signingConfig = signingConfigs.getByName("releaseSign")
            }
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
    buildFeatures { compose = true }

    // libazalea.so (program Rust) dibuat oleh GitHub Actions ke app/src/main/jniLibs/arm64-v8a/
    packaging {
        jniLibs { useLegacyPackaging = true }
        resources {
            excludes += setOf("META-INF/AL2.0", "META-INF/LGPL2.1", "META-INF/*.kotlin_module")
        }
    }
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2024.12.01"))
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
    implementation("com.squareup.okhttp3:okhttp:4.12.0")   // WebSocket ke Node
}
