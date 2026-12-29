package com.azalea.app

import android.content.Context
import android.content.SharedPreferences
import android.net.Uri
import kotlinx.coroutines.flow.MutableStateFlow
import org.json.JSONArray
import org.json.JSONObject
import java.util.UUID

data class DiscordFilter(
    val id: String = UUID.randomUUID().toString(),
    val name: String = "",
    val type: String = "whitelist",        // whitelist | blacklist
    val useCustomProfile: Boolean = false,
    val useGroup: Boolean = false,         // true = group(1) nick + auto PP, group(2) pesan (mode regex)
    val customName: String = "",
    val customAvatarUrl: String = "",
    val pattern: String = "",
)

data class DiscordWebhook(
    val id: String = UUID.randomUUID().toString(),
    val name: String = "",
    val url: String = "",
    val enabled: Boolean = true,
    val sendStatus: Boolean = true,
    val sendChat: Boolean = true,
    val sendShowItems: Boolean = true,
    val sendJoinLeave: Boolean = false,
    val joinLeaveFilter: String = "",
    val onlyWhenUnblocked: Boolean = true,
    val filters: List<DiscordFilter> = emptyList(),
)

data class AiConfig(
    val baseUrl: String = "https://generativelanguage.googleapis.com/v1beta/openai",
    val model: String = "gemini-2.5-flash",
    val apiKey: String = "",
    val systemPrompt: String = "Kamu adalah pemain Minecraft biasa. Jawab singkat (1 kalimat), santai bahasa Indonesia, tanpa markdown, tanpa emoji berlebihan, dan jangan pernah menulis perintah slash (/).",
    val maxReplyChars: Int = 160,
    val cooldownSec: Int = 12,
)

data class AiRule(
    val id: String = UUID.randomUUID().toString(),
    val name: String = "",
    val enabled: Boolean = true,
    val mode: String = "draft",          // draft | auto
    val pattern: String = "",            // regex 2-group: group(1) pengirim, group(2) isi pesan
    val sendPrefix: String = "",         // mis. "/. ", "/p ", atau "" untuk chat biasa
    val aliases: String = "",            // pisah koma
    val allowedSenders: String = "",     // pisah koma, kosong = semua
    val includeContextRuleIds: List<String> = emptyList(),
    val includePublicContext: Boolean = false,
    val webhookId: String = "",
    val promptOverride: String = "",
)

data class Server(
    val id: String,
    val name: String,
    val host: String,
    val port: Int,
    val version: String,
    val discordWebhooks: List<DiscordWebhook> = emptyList(),
    val aiRules: List<AiRule> = emptyList(),
)

data class Account(val id: String, val username: String)

data class QuickCmdItem(val label: String, val cmd: String, val send: Boolean = false)

data class AppPrefs(
    val chatShowTime: Boolean = false,
    val chatShowSeconds: Boolean = false,
    val chatShowHead: Boolean = false,
    val chatShowQuickCmd: Boolean = true,
    val chatShowUnread: Boolean = true,
    val chatQuickCmds: List<QuickCmdItem> = DEFAULT_QUICK_CMDS,
    val ai: AiConfig = AiConfig(),
)

val DEFAULT_QUICK_CMDS = listOf(
    QuickCmdItem("/home", "/home", false),
    QuickCmdItem("/spawn", "/spawn", false),
    QuickCmdItem("/bal", "/bal", false),
    QuickCmdItem("/is", "/is", false),
    QuickCmdItem("/tpa", "/tpa ", false),
    QuickCmdItem("/msg", "/msg ", false),
)

fun readUriText(ctx: Context, uri: Uri): String {
    ctx.contentResolver.openInputStream(uri)?.use { ins ->
        return ins.bufferedReader(Charsets.UTF_8).readText()
    }
    throw IllegalStateException("Tidak bisa membuka file")
}

fun writeUriText(ctx: Context, uri: Uri, text: String) {
    ctx.contentResolver.openOutputStream(uri)?.use { out ->
        out.write(text.toByteArray(Charsets.UTF_8))
        out.flush()
        return
    }
    throw IllegalStateException("Tidak bisa menyimpan file")
}

/** Daftar server dan akun (username) yang terpisah, disimpan sebagai JSON di SharedPreferences. */
object Store {
    val revision = MutableStateFlow(0)
    val appPrefs = MutableStateFlow(AppPrefs())
    private var prefs: SharedPreferences? = null

    @Synchronized
    fun init(ctx: Context) {
        if (prefs != null) return
        val p = ctx.getSharedPreferences("profiles", Context.MODE_PRIVATE)
        prefs = p
        if (!p.contains("servers")) migrate(p)
        loadAppPrefs()
    }

    private fun parseAppPrefs(obj: JSONObject?): AppPrefs {
        if (obj == null) return AppPrefs()
        val cmds = if (obj.has("chat_quick_cmds") && obj.optJSONArray("chat_quick_cmds") != null) {
            val arr = obj.optJSONArray("chat_quick_cmds")!!
            val out = ArrayList<QuickCmdItem>(arr.length())
            for (i in 0 until arr.length()) {
                val item = arr.optJSONObject(i) ?: continue
                val cmd = item.optString("cmd")
                if (cmd.isBlank()) continue
                val label = item.optString("label").ifBlank { cmd.trim() }
                out.add(QuickCmdItem(label, cmd, item.optBoolean("send", false)))
            }
            out
        } else {
            DEFAULT_QUICK_CMDS
        }
        val aiObj = obj.optJSONObject("ai")
        val ai = if (aiObj != null) {
            val defAi = AiConfig()
            AiConfig(
                baseUrl = aiObj.optString("base_url").ifBlank { defAi.baseUrl },
                model = aiObj.optString("model").ifBlank { defAi.model },
                apiKey = aiObj.optString("api_key"),
                systemPrompt = aiObj.optString("system_prompt").ifBlank { defAi.systemPrompt },
                maxReplyChars = aiObj.optInt("max_reply_chars", defAi.maxReplyChars).coerceIn(20, 220),
                cooldownSec = aiObj.optInt("cooldown_sec", defAi.cooldownSec).coerceIn(3, 300),
            )
        } else {
            AiConfig()
        }
        return AppPrefs(
            chatShowTime = obj.optBoolean("chat_show_time", false),
            chatShowSeconds = obj.optBoolean("chat_show_seconds", false),
            chatShowHead = obj.optBoolean("chat_show_head", false),
            chatShowQuickCmd = obj.optBoolean("chat_show_quick_cmd", true),
            chatShowUnread = obj.optBoolean("chat_show_unread", true),
            chatQuickCmds = cmds,
            ai = ai,
        )
    }

    private fun serializeAppPrefs(ap: AppPrefs, includeSecrets: Boolean = true): JSONObject {
        val arr = JSONArray()
        for (q in ap.chatQuickCmds) {
            arr.put(
                JSONObject()
                    .put("label", q.label)
                    .put("cmd", q.cmd)
                    .put("send", q.send)
            )
        }
        val aiObj = JSONObject()
            .put("base_url", ap.ai.baseUrl)
            .put("model", ap.ai.model)
            .put("api_key", if (includeSecrets) ap.ai.apiKey else "")
            .put("system_prompt", ap.ai.systemPrompt)
            .put("max_reply_chars", ap.ai.maxReplyChars)
            .put("cooldown_sec", ap.ai.cooldownSec)
        return JSONObject()
            .put("chat_show_time", ap.chatShowTime)
            .put("chat_show_seconds", ap.chatShowSeconds)
            .put("chat_show_head", ap.chatShowHead)
            .put("chat_show_quick_cmd", ap.chatShowQuickCmd)
            .put("chat_show_unread", ap.chatShowUnread)
            .put("chat_quick_cmds", arr)
            .put("ai", aiObj)
    }

    private fun loadAppPrefs() {
        val raw = prefs?.getString("app_prefs", null)
        val obj = try { if (raw.isNullOrBlank()) null else JSONObject(raw) } catch (_: Throwable) { null }
        appPrefs.value = parseAppPrefs(obj)
    }

    @Synchronized
    fun updateAppPrefs(transform: (AppPrefs) -> AppPrefs) {
        val next = transform(appPrefs.value)
        appPrefs.value = next
        prefs?.edit()?.putString("app_prefs", serializeAppPrefs(next).toString())?.apply()
    }

    /** Dari format lama (satu profil = server + username) ke server dan akun terpisah. */
    private fun migrate(p: SharedPreferences) {
        val servers = ArrayList<Server>()
        val accounts = ArrayList<Account>()
        try {
            val a = JSONArray(p.getString("list", "[]") ?: "[]")
            for (i in 0 until a.length()) {
                val o = a.getJSONObject(i)
                servers.add(
                    Server(
                        o.optString("id").ifBlank { UUID.randomUUID().toString() }, o.optString("name"),
                        o.optString("host"), o.optInt("port", 25565), o.optString("version", "1.21.11")
                    )
                )
                val u = o.optString("username")
                if (u.isNotBlank() && accounts.none { it.username == u }) accounts.add(Account(UUID.randomUUID().toString(), u))
            }
        } catch (_: Throwable) { }
        saveServers(servers)
        saveAccounts(accounts)
        p.edit().putString("selected", accounts.firstOrNull()?.id ?: "").apply()
    }

    // ----- server -----
    private fun parseFilters(arr: JSONArray?): List<DiscordFilter> {
        if (arr == null) return emptyList()
        val out = ArrayList<DiscordFilter>(arr.length())
        for (i in 0 until arr.length()) {
            val o = arr.optJSONObject(i) ?: continue
            val t = o.optString("type", "whitelist").lowercase()
            out.add(
                DiscordFilter(
                    id = o.optString("id").ifBlank { UUID.randomUUID().toString() },
                    name = o.optString("name"),
                    type = if (t == "blacklist") "blacklist" else "whitelist",
                    useCustomProfile = o.optBoolean("use_custom_profile", false),
                    useGroup = o.optBoolean("use_group", false),
                    customName = o.optString("custom_name"),
                    customAvatarUrl = o.optString("custom_avatar_url"),
                    pattern = o.optString("pattern"),
                )
            )
        }
        return out
    }

    private fun serializeFilters(list: List<DiscordFilter>): JSONArray {
        val a = JSONArray()
        for (f in list) {
            a.put(
                JSONObject()
                    .put("id", f.id)
                    .put("name", f.name)
                    .put("type", f.type)
                    .put("use_custom_profile", f.useCustomProfile)
                    .put("use_group", f.useGroup)
                    .put("custom_name", f.customName)
                    .put("custom_avatar_url", f.customAvatarUrl)
                    .put("pattern", f.pattern)
            )
        }
        return a
    }

    private fun parseWebhooks(arr: JSONArray?): List<DiscordWebhook> {
        if (arr == null) return emptyList()
        val out = ArrayList<DiscordWebhook>(arr.length())
        for (i in 0 until arr.length()) {
            val o = arr.optJSONObject(i) ?: continue
            val filters = parseFilters(o.optJSONArray("filters"))
            out.add(
                DiscordWebhook(
                    id = o.optString("id").ifBlank { UUID.randomUUID().toString() },
                    name = o.optString("name"),
                    url = o.optString("url"),
                    enabled = o.optBoolean("enabled", true),
                    sendStatus = o.optBoolean("send_status", true),
                    sendChat = o.optBoolean("send_chat", true),
                    sendShowItems = o.optBoolean("send_show_items", true),
                    sendJoinLeave = o.optBoolean("send_join_leave", false),
                    joinLeaveFilter = o.optString("join_leave_filter"),
                    onlyWhenUnblocked = o.optBoolean("only_unblocked", true),
                    filters = filters,
                )
            )
        }
        return out
    }

    private fun serializeWebhooks(list: List<DiscordWebhook>): JSONArray {
        val a = JSONArray()
        for (w in list) {
            a.put(
                JSONObject()
                    .put("id", w.id)
                    .put("name", w.name)
                    .put("url", w.url)
                    .put("enabled", w.enabled)
                    .put("send_status", w.sendStatus)
                    .put("send_chat", w.sendChat)
                    .put("send_show_items", w.sendShowItems)
                    .put("send_join_leave", w.sendJoinLeave)
                    .put("join_leave_filter", w.joinLeaveFilter)
                    .put("only_unblocked", w.onlyWhenUnblocked)
                    .put("filters", serializeFilters(w.filters))
            )
        }
        return a
    }

    private fun parseAiRules(arr: JSONArray?): List<AiRule> {
        if (arr == null) return emptyList()
        val out = ArrayList<AiRule>(arr.length())
        for (i in 0 until arr.length()) {
            val o = arr.optJSONObject(i) ?: continue
            val ctxArr = o.optJSONArray("include_ctx_ids")
            val ctxIds = ArrayList<String>()
            if (ctxArr != null) {
                for (j in 0 until ctxArr.length()) {
                    val v = ctxArr.optString(j).trim()
                    if (v.isNotEmpty()) ctxIds.add(v)
                }
            }
            val mode = if (o.optString("mode") == "auto") "auto" else "draft"
            out.add(
                AiRule(
                    id = o.optString("id").ifBlank { UUID.randomUUID().toString() },
                    name = o.optString("name"),
                    enabled = o.optBoolean("enabled", true),
                    mode = mode,
                    pattern = o.optString("pattern"),
                    sendPrefix = o.optString("send_prefix"),
                    aliases = o.optString("aliases"),
                    allowedSenders = o.optString("allowed_senders"),
                    includeContextRuleIds = ctxIds,
                    includePublicContext = o.optBoolean("include_public_ctx", false),
                    webhookId = o.optString("webhook_id"),
                    promptOverride = o.optString("prompt_override"),
                )
            )
        }
        return out
    }

    private fun serializeAiRules(list: List<AiRule>): JSONArray {
        val a = JSONArray()
        for (r in list) {
            val ctxArr = JSONArray()
            for (cid in r.includeContextRuleIds) ctxArr.put(cid)
            a.put(
                JSONObject()
                    .put("id", r.id)
                    .put("name", r.name)
                    .put("enabled", r.enabled)
                    .put("mode", r.mode)
                    .put("pattern", r.pattern)
                    .put("send_prefix", r.sendPrefix)
                    .put("aliases", r.aliases)
                    .put("allowed_senders", r.allowedSenders)
                    .put("include_ctx_ids", ctxArr)
                    .put("include_public_ctx", r.includePublicContext)
                    .put("webhook_id", r.webhookId)
                    .put("prompt_override", r.promptOverride)
            )
        }
        return a
    }

    private fun serverToJson(s: Server): JSONObject = JSONObject()
        .put("id", s.id)
        .put("name", s.name)
        .put("host", s.host)
        .put("port", s.port)
        .put("version", s.version)
        .put("discord_webhooks", serializeWebhooks(s.discordWebhooks))
        .put("ai_rules", serializeAiRules(s.aiRules))

    private fun serverFromJson(o: JSONObject): Server = Server(
        id = o.optString("id").ifBlank { UUID.randomUUID().toString() },
        name = o.optString("name").ifBlank { o.optString("host") },
        host = o.optString("host"),
        port = o.optInt("port", 25565),
        version = o.optString("version", "auto").ifBlank { "auto" },
        discordWebhooks = parseWebhooks(o.optJSONArray("discord_webhooks")),
        aiRules = parseAiRules(o.optJSONArray("ai_rules")),
    )

    fun servers(): List<Server> {
        val a = JSONArray(prefs?.getString("servers", "[]") ?: "[]")
        return (0 until a.length()).map { i -> serverFromJson(a.getJSONObject(i)) }
    }

    private fun saveServers(list: List<Server>) {
        val a = JSONArray()
        for (s in list) a.put(serverToJson(s))
        prefs?.edit()?.putString("servers", a.toString())?.apply()
    }

    fun upsertServer(s: Server): List<Server> {
        val l = servers().toMutableList()
        val i = l.indexOfFirst { it.id == s.id }
        if (i >= 0) l[i] = s else l.add(s)
        saveServers(l)
        return l
    }

    fun deleteServer(id: String): List<Server> {
        val l = servers().filter { it.id != id }
        saveServers(l)
        return l
    }

    // ----- setelan modul: {"<modul>": {"<kunci>": nilai}} -----
    private fun modules(): JSONObject = try {
        JSONObject(prefs?.getString("modules", "{}") ?: "{}")
    } catch (_: Throwable) { JSONObject() }

    fun modulesJson(): JSONObject = modules()

    fun moduleGet(id: String, key: String): Any? {
        val m = modules().optJSONObject(id) ?: return null
        return if (m.has(key) && !m.isNull(key)) m.get(key) else null
    }

    @Synchronized
    fun moduleSet(id: String, key: String, value: Any) {
        val o = modules()
        val m = o.optJSONObject(id) ?: JSONObject().also { o.put(id, it) }
        m.put(key, value)
        prefs?.edit()?.putString("modules", o.toString())?.apply()
    }

    @Synchronized
    fun moduleReplace(id: String, obj: JSONObject) {
        val o = modules()
        o.put(id, JSONObject(obj.toString()))
        prefs?.edit()?.putString("modules", o.toString())?.apply()
    }

    // ----- storage modul: {"<modul>": {...}} -----
    fun storageAll(): JSONObject = try {
        JSONObject(prefs?.getString("mstorage", "{}") ?: "{}")
    } catch (_: Throwable) { JSONObject() }

    @Synchronized
    fun storagePut(m: String, obj: JSONObject) {
        val o = storageAll()
        o.put(m, obj)
        prefs?.edit()?.putString("mstorage", o.toString())?.apply()
    }

    // ----- akun -----
    fun accounts(): List<Account> {
        val a = JSONArray(prefs?.getString("accounts", "[]") ?: "[]")
        return (0 until a.length()).map { i ->
            val o = a.getJSONObject(i)
            Account(o.optString("id"), o.optString("username"))
        }
    }

    private fun saveAccounts(list: List<Account>) {
        val a = JSONArray()
        for (x in list) a.put(JSONObject().put("id", x.id).put("username", x.username))
        prefs?.edit()?.putString("accounts", a.toString())?.apply()
    }

    fun upsertAccount(x: Account): List<Account> {
        val l = accounts().toMutableList()
        val i = l.indexOfFirst { it.id == x.id }
        if (i >= 0) l[i] = x else l.add(x)
        saveAccounts(l)
        return l
    }

    fun deleteAccount(id: String): List<Account> {
        val l = accounts().filter { it.id != id }
        saveAccounts(l)
        return l
    }

    /** Akun yang dipilih; kalau yang tersimpan sudah tidak ada, pakai akun pertama. */
    fun selectedAccountId(): String {
        val all = accounts()
        val saved = prefs?.getString("selected", "") ?: ""
        return if (all.any { it.id == saved }) saved else (all.firstOrNull()?.id ?: "")
    }

    fun setSelectedAccount(id: String) {
        prefs?.edit()?.putString("selected", id)?.apply()
    }

    // ----- backup & restore penuh -----
    fun exportBackupJson(): String {
        val serversArr = JSONArray()
        for (s in servers()) {
            serversArr.put(serverToJson(s))
        }
        val accountsArr = JSONArray()
        for (a in accounts()) {
            accountsArr.put(JSONObject().put("id", a.id).put("username", a.username))
        }
        return JSONObject()
            .put("type", "azalea_backup")
            .put("version", 1)
            .put("exported_at", System.currentTimeMillis())
            .put("servers", serversArr)
            .put("accounts", accountsArr)
            .put("selected", selectedAccountId())
            .put("modules", modulesJson())
            .put("storage", storageAll())
            .put("app_prefs", serializeAppPrefs(appPrefs.value, includeSecrets = false))
            .toString(2)
    }

    @Synchronized
    fun restoreBackupJson(raw: String): Result<String> {
        return try {
            val root = JSONObject(raw)
            val kind = root.optString("type", "")
            if (kind == "azalea_module_settings") {
                return Result.failure(IllegalArgumentException("Ini file setelan 1 modul. Import lewat tab Setelan modul terkait."))
            }
            if (kind == "azalea_module_storage") {
                return Result.failure(IllegalArgumentException("Ini file storage 1 modul. Import lewat tab Storage modul terkait."))
            }
            val hasKnownSection = kind == "azalea_backup" ||
                root.has("servers") || root.has("accounts") || root.has("modules") || root.has("storage")
            if (!hasKnownSection) {
                return Result.failure(IllegalArgumentException("Format file backup tidak dikenali."))
            }

            var svCount = 0
            var accCount = 0
            var modCount = 0
            var stCount = 0

            if (root.has("servers")) {
                val arr = root.optJSONArray("servers") ?: JSONArray()
                val next = ArrayList<Server>()
                for (i in 0 until arr.length()) {
                    val o = arr.optJSONObject(i) ?: continue
                    val host = o.optString("host").trim()
                    if (host.isEmpty()) continue
                    next.add(serverFromJson(o).copy(host = host))
                }
                saveServers(next)
                svCount = next.size
            }

            if (root.has("accounts")) {
                val arr = root.optJSONArray("accounts") ?: JSONArray()
                val next = ArrayList<Account>()
                for (i in 0 until arr.length()) {
                    val o = arr.optJSONObject(i) ?: continue
                    val user = o.optString("username").trim()
                    if (user.isEmpty()) continue
                    next.add(
                        Account(
                            id = o.optString("id").ifBlank { UUID.randomUUID().toString() },
                            username = user,
                        )
                    )
                }
                saveAccounts(next)
                accCount = next.size
            }

            if (root.has("selected")) {
                setSelectedAccount(root.optString("selected", ""))
            } else if (root.has("accounts")) {
                setSelectedAccount(selectedAccountId())
            }

            if (root.has("modules")) {
                val modsObj = root.optJSONObject("modules") ?: JSONObject()
                val cleanMods = JSONObject()
                for (modId in modsObj.keys()) {
                    val mVal = modsObj.optJSONObject(modId) ?: continue
                    cleanMods.put(modId, JSONObject(mVal.toString()))
                    modCount++
                }
                prefs?.edit()?.putString("modules", cleanMods.toString())?.apply()
                for (modId in cleanMods.keys()) {
                    val mVal = cleanMods.optJSONObject(modId) ?: continue
                    for (k in mVal.keys()) {
                        val v = mVal.opt(k)
                        if (v != null && v != JSONObject.NULL) {
                            Core.sendSetting(modId, k, v)
                        }
                    }
                }
            }

            if (root.has("storage")) {
                val stObj = root.optJSONObject("storage") ?: JSONObject()
                val cleanSt = JSONObject()
                for (modId in stObj.keys()) {
                    val sVal = stObj.optJSONObject(modId) ?: continue
                    cleanSt.put(modId, JSONObject(sVal.toString()))
                    stCount++
                }
                prefs?.edit()?.putString("mstorage", cleanSt.toString())?.apply()
                ModStorage.load()
                for (modId in cleanSt.keys()) {
                    val sVal = cleanSt.optJSONObject(modId) ?: continue
                    Core.sendStorage(modId, sVal)
                }
            }

            if (root.has("app_prefs")) {
                val apObj = root.optJSONObject("app_prefs")
                val prevKey = appPrefs.value.ai.apiKey
                val parsed0 = parseAppPrefs(apObj)
                val parsed = if (parsed0.ai.apiKey.isBlank() && prevKey.isNotBlank()) {
                    parsed0.copy(ai = parsed0.ai.copy(apiKey = prevKey))
                } else parsed0
                appPrefs.value = parsed
                prefs?.edit()?.putString("app_prefs", serializeAppPrefs(parsed).toString())?.apply()
            }
            Modules.notifyExternalReload()
            revision.value++
            Result.success("Backup dipulihkan ($svCount server, $accCount akun, $modCount setelan modul, $stCount storage)")
        } catch (e: Throwable) {
            Result.failure(IllegalArgumentException("Gagal membaca backup: ${e.message ?: e.javaClass.simpleName}"))
        }
    }
}
