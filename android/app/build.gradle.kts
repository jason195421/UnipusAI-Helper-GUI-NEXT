import java.util.Properties

plugins {
    id("com.android.application")
    id("com.chaquo.python")
    id("org.jetbrains.kotlin.plugin.compose")
}

// Release signing is optional for local debug builds. Never commit keystore.properties
// or the keystore itself; CI injects both from repository secrets.
val signingFile = rootProject.file("keystore.properties")
val signingValues = if (signingFile.isFile) {
    Properties().apply { signingFile.inputStream().use { load(it) } }
} else null
val envStore = System.getenv("ANDROID_KEYSTORE_FILE")
val envPassword = System.getenv("ANDROID_KEYSTORE_PASSWORD")
val envAlias = System.getenv("ANDROID_KEY_ALIAS")
val envKeyPassword = System.getenv("ANDROID_KEY_PASSWORD")
val hasReleaseSigning = signingValues != null || (
    !envStore.isNullOrEmpty() && !envPassword.isNullOrEmpty()
        && !envAlias.isNullOrEmpty() && !envKeyPassword.isNullOrEmpty())

android {
    namespace = "io.github.unipus.helper"
    compileSdk = 37
    compileSdkMinor = 2
    ndkVersion = "28.2.13676358"
    defaultConfig {
        applicationId = "io.github.unipus.helper"
        minSdk = 26
        targetSdk = 37
        versionCode = 6
        versionName = "3.9.31-android.6"
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
        externalNativeBuild {
            cmake { arguments += "-DANDROID_SUPPORT_FLEXIBLE_PAGE_SIZES=ON" }
        }
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }
    compileOptions {
        sourceCompatibility = JavaVersion.toVersion(25)
        targetCompatibility = JavaVersion.toVersion(25)
    }
    if (hasReleaseSigning) {
        signingConfigs {
            create("release") {
                if (signingValues != null) {
                    storeFile = rootProject.file(signingValues.getProperty("storeFile"))
                    storePassword = signingValues.getProperty("storePassword")
                    keyAlias = signingValues.getProperty("keyAlias")
                    keyPassword = signingValues.getProperty("keyPassword")
                } else {
                    storeFile = rootProject.file(envStore!!)
                    storePassword = envPassword!!
                    keyAlias = envAlias!!
                    keyPassword = envKeyPassword!!
                }
            }
        }
    }
    buildTypes {
        getByName("release") {
            isMinifyEnabled = false
            if (hasReleaseSigning) signingConfig = signingConfigs.getByName("release")
        }
    }
    buildFeatures {
        compose = true
    }
    externalNativeBuild {
        cmake {
            path = file("src/main/cpp/CMakeLists.txt")
            version = "3.22.1"
        }
    }
    sourceSets.getByName("main").assets.srcDir("build/generated/audio-assets")
    sourceSets.getByName("androidTest").assets.srcDir("build/generated/audio-test-assets")
}

val prepareNativeAudio by tasks.registering(Exec::class) {
    val python = project.findProperty("pythonExecutable") as? String ?: "python3"
    commandLine(python, rootProject.file("../scripts/prepare_android_audio.py"))
    inputs.files(rootProject.file("../scripts/prepare_android_audio.py"), rootProject.file("../UnipusAI_Helper.py"))
    outputs.dirs(file("build/native-deps"), file("build/generated/audio-assets"), file("build/generated/audio-test-assets"))
}
tasks.configureEach {
    if (name == "preBuild" || name.startsWith("configureCMake")) dependsOn(prepareNativeAudio)
}

chaquopy {
    defaultConfig {
        version = "3.12"
        buildPython(project.findProperty("pythonExecutable") as? String ?: "python3")
        pip { install("requests==2.32.5") }
    }
    sourceSets {
        getByName("main") { srcDir("build/python-src") }
    }
}

kotlin {
    jvmToolchain(25)
}

dependencies {
    val miuix = "0.9.5-rc06"
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.activity:activity-compose:1.13.0")
    implementation("top.yukonga.miuix.kmp:miuix-core-android:$miuix")
    implementation("top.yukonga.miuix.kmp:miuix-ui-android:$miuix")
    implementation("top.yukonga.miuix.kmp:miuix-material-android:$miuix")
    implementation("top.yukonga.miuix.kmp:miuix-blur-android:$miuix")
    implementation("top.yukonga.miuix.kmp:miuix-glass-android:$miuix")
    implementation("top.yukonga.miuix.kmp:miuix-icons-symbol-android:$miuix")
    implementation("androidx.compose.ui:ui:1.13.1")
    implementation("androidx.compose.foundation:foundation:1.13.1")
    implementation("androidx.compose.runtime:runtime:1.13.1")
    androidTestImplementation("androidx.test:runner:1.6.2")
    androidTestImplementation("androidx.test.ext:junit:1.2.1")
}
