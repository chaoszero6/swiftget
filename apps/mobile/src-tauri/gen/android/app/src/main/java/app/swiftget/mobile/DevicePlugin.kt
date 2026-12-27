package app.swiftget.mobile

import android.Manifest
import android.app.Activity
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.webkit.MimeTypeMap
import android.webkit.WebView
import androidx.activity.result.ActivityResult
import androidx.documentfile.provider.DocumentFile
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.File
import java.io.OutputStream
import kotlin.concurrent.thread

@InvokeArg
class ActiveArgs { var count: Int = 0; lateinit var text: String }

@InvokeArg
class ExportArgs { lateinit var path: String; lateinit var name: String; var folder: String? = null }

@InvokeArg
class UriArgs { lateinit var uri: String; var name: String = "" }

@InvokeArg
class HoldArgs { var on: Boolean = false }

/** What only Android itself can do for the app. Called from Rust, never from web pages. */
@TauriPlugin
class DevicePlugin(private val activity: Activity) : Plugin(activity) {
  companion object {
    /** A link handed over by another app or by our browser, waiting for the user's choice. */
    @Volatile var pending: JSObject? = null
  }

  private var askedToNotify = false
  private val multicast by lazy {
    val wifi = activity.applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
    wifi.createMulticastLock("swiftget").apply { setReferenceCounted(false) }
  }

  override fun load(webView: WebView) = take(activity.intent)

  override fun onNewIntent(intent: Intent) = take(intent)

  private fun take(intent: Intent?) {
    if (intent?.action != Intent.ACTION_SEND) return
    val text = intent.getStringExtra(Intent.EXTRA_TEXT) ?: return
    // Browsers often share "Title https://address".
    val url = Regex("(?i)\\b(https?|ftp)://\\S+").find(text)?.value ?: return
    pending = JSObject().put("url", url)
    intent.action = Intent.ACTION_MAIN // do not offer it again when the screen rotates
  }

  @Command
  fun shared(invoke: Invoke) {
    val link = pending
    pending = null
    invoke.resolve(link ?: JSObject())
  }

  @Command
  fun device(invoke: Invoke) {
    val cm = activity.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
    val unmetered = cm.getNetworkCapabilities(cm.activeNetwork)
      ?.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED) ?: false
    invoke.resolve(JSObject().put("name", Build.MODEL).put("unmetered", unmetered))
  }

  /** Lets the app hear the PC announce itself; costs battery, so only while searching. */
  @Command
  fun multicast(invoke: Invoke) {
    if (invoke.parseArgs(HoldArgs::class.java).on) multicast.acquire() else multicast.release()
    invoke.resolve()
  }

  @Command
  fun active(invoke: Invoke) {
    val args = invoke.parseArgs(ActiveArgs::class.java)
    if (args.count > 0 && !askedToNotify && Build.VERSION.SDK_INT >= 33) {
      askedToNotify = true
      activity.requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 71)
    }
    try {
      DownloadService.update(activity, args.count, args.text)
    } catch (_: IllegalStateException) {
      // Android forbids starting this from the background; the next update from the open app does it.
    }
    invoke.resolve()
  }

  @Command
  fun pickFolder(invoke: Invoke) {
    startActivityForResult(invoke, Intent(Intent.ACTION_OPEN_DOCUMENT_TREE), "folderPicked")
  }

  @ActivityCallback
  fun folderPicked(invoke: Invoke, result: ActivityResult) {
    val uri = result.data?.data ?: return invoke.resolve(JSObject())
    val access = Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
    activity.contentResolver.takePersistableUriPermission(uri, access)
    val name = DocumentFile.fromTreeUri(activity, uri)?.name ?: "Chosen folder"
    invoke.resolve(JSObject().put("uri", uri.toString()).put("name", name))
  }

  private fun mime(name: String): String =
    MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase())
      ?: "application/octet-stream"

  /** Moves a finished file out of the app's own folder to where the user keeps downloads. */
  @Command
  fun export(invoke: Invoke) {
    val args = invoke.parseArgs(ExportArgs::class.java)
    thread {
      try {
        val source = File(args.path)
        val uri = args.folder?.let { toFolder(source, args.name, Uri.parse(it)) } ?: toDownloads(source, args.name)
        source.delete()
        invoke.resolve(JSObject().put("uri", uri.toString()))
      } catch (e: Exception) {
        invoke.reject(e.message ?: "The file could not be saved")
      }
    }
  }

  private fun copy(source: File, out: OutputStream?) {
    (out ?: throw java.io.IOException("The folder is not writable")).use { o ->
      source.inputStream().use { it.copyTo(o, 256 * 1024) }
    }
  }

  /** Null when the chosen folder is gone, so the file goes to Downloads instead. */
  private fun toFolder(source: File, name: String, tree: Uri): Uri? {
    val folder = DocumentFile.fromTreeUri(activity, tree)?.takeIf { it.canWrite() } ?: return null
    val file = folder.createFile(mime(name), name) ?: return null
    try {
      copy(source, activity.contentResolver.openOutputStream(file.uri))
    } catch (e: Exception) {
      file.delete()
      throw e
    }
    return file.uri
  }

  private fun toDownloads(source: File, name: String): Uri {
    val resolver = activity.contentResolver
    val values = ContentValues().apply {
      put(MediaStore.Downloads.DISPLAY_NAME, name)
      put(MediaStore.Downloads.MIME_TYPE, mime(name))
      put(MediaStore.Downloads.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS)
      put(MediaStore.Downloads.IS_PENDING, 1)
    }
    val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
      ?: throw java.io.IOException("Downloads is not available")
    try {
      copy(source, resolver.openOutputStream(uri))
    } catch (e: Exception) {
      resolver.delete(uri, null, null)
      throw e
    }
    resolver.update(uri, ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) }, null, null)
    return uri
  }

  @Command
  fun openFile(invoke: Invoke) {
    val args = invoke.parseArgs(UriArgs::class.java)
    val view = Intent(Intent.ACTION_VIEW).setDataAndType(Uri.parse(args.uri), mime(args.name))
      .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    try {
      activity.startActivity(Intent.createChooser(view, args.name))
      invoke.resolve()
    } catch (e: Exception) {
      invoke.reject("No app on this phone opens this file")
    }
  }

  @Command
  fun browse(invoke: Invoke) {
    activity.startActivity(Intent(activity, BrowserActivity::class.java))
    invoke.resolve()
  }
}
