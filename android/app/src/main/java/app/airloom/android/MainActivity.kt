package app.airloom.android

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import app.airloom.android.ui.AirLoomApp
import app.airloom.android.ui.theme.AirLoomTheme

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            AirLoomTheme {
                AirLoomApp()
            }
        }
    }
}
