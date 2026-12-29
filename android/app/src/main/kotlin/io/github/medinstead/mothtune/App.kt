package io.github.medinstead.mothtune

import android.app.Application
import android.os.Build

class App : Application() {
    override fun onCreate() {
        super.onCreate()
        Prefs.start(this)
        Engine.start(filesDir.path, Build.MODEL)
        Model.start(this)
    }
}
