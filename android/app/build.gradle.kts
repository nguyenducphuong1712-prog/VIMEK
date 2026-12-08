plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "vn.vimek.keyboard"
    compileSdk = 35

    defaultConfig {
        applicationId = "vn.vimek.keyboard"
        minSdk = 24
        targetSdk = 35
        // Each build numbered higher than the last, so it installs over the one before.
        versionCode = System.getenv("GITHUB_RUN_NUMBER")?.toIntOrNull() ?: 1
        versionName = "0.2." + (System.getenv("GITHUB_RUN_NUMBER") ?: "0")
        ndk {
            abiFilters += listOf("arm64-v8a", "armeabi-v7a", "x86_64")
        }
    }

    // The fixed key from the repository secrets (see .github/workflows/android.yml): every build
    // is signed alike and installs over the one before. Without it, the debug key of the machine.
    val keystore = System.getenv("VIMEK_KEYSTORE")?.let { file(it) }?.takeIf { it.exists() }
    signingConfigs {
        if (keystore != null) {
            create("fixed") {
                storeFile = keystore
                storePassword = System.getenv("VIMEK_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("VIMEK_KEY_ALIAS")
                keyPassword = System.getenv("VIMEK_KEY_PASSWORD")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            signingConfig = signingConfigs.findByName("fixed") ?: signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
}
