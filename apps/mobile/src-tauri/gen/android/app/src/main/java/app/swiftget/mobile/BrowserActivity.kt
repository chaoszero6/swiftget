package app.swiftget.mobile

import android.annotation.SuppressLint
import android.os.Bundle
import android.view.inputmethod.EditorInfo
import android.webkit.CookieManager
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.Toast
import androidx.activity.addCallback
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import app.tauri.plugin.JSObject

/** A small browser whose file downloads go to SwiftGet, for files behind a sign-in. */
class BrowserActivity : AppCompatActivity() {
  @SuppressLint("SetJavaScriptEnabled")
  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    val web = WebView(this)
    val address = EditText(this).apply {
      hint = "Address or search"
      isSingleLine = true
      inputType = EditorInfo.TYPE_TEXT_VARIATION_URI or EditorInfo.TYPE_CLASS_TEXT
      imeOptions = EditorInfo.IME_ACTION_GO
    }
    val go = {
      val text = address.text.toString().trim()
      if (text.isNotEmpty()) web.loadUrl(target(text))
    }
    address.setOnEditorActionListener { _, _, _ -> go(); true }
    val bar = LinearLayout(this).apply {
      addView(address, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
      addView(Button(context).apply { text = "Go"; setOnClickListener { go() } })
      addView(Button(context).apply { text = "Close"; setOnClickListener { finish() } })
    }
    val root = LinearLayout(this).apply {
      orientation = LinearLayout.VERTICAL
      addView(bar)
      addView(web, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f))
    }
    ViewCompat.setOnApplyWindowInsetsListener(root) { v, insets ->
      val i = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.ime())
      v.setPadding(i.left, i.top, i.right, i.bottom)
      insets
    }
    setContentView(root)

    web.settings.apply {
      javaScriptEnabled = true
      domStorageEnabled = true
      allowFileAccess = false
      allowContentAccess = false
    }
    web.webViewClient = object : WebViewClient() {
      // Pages may not open other apps from here.
      override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest) =
        request.url.scheme !in listOf("http", "https")

      override fun doUpdateVisitedHistory(view: WebView, url: String, isReload: Boolean) = address.setText(url)
    }
    web.setDownloadListener { url, userAgent, _, _, _ ->
      if (!url.startsWith("http")) {
        Toast.makeText(this, "This page makes the file itself, so it cannot be downloaded here", Toast.LENGTH_LONG).show()
        return@setDownloadListener
      }
      DevicePlugin.pending = JSObject().put("url", url).put("user_agent", userAgent)
        .put("cookie", CookieManager.getInstance().getCookie(url)).put("referer", web.url)
      finish()
    }
    onBackPressedDispatcher.addCallback(this) { if (web.canGoBack()) web.goBack() else finish() }
  }

  private fun target(text: String): String = when {
    Regex("(?i)^https?://.+").matches(text) -> text
    Regex("^[^\\s/]+\\.[^\\s]+$").matches(text) -> "https://$text"
    else -> "https://duckduckgo.com/?q=" + java.net.URLEncoder.encode(text, "UTF-8")
  }
}
