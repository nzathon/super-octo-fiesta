package com.azalea.app

import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONArray
import org.json.JSONObject
import java.util.ArrayDeque
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import kotlin.random.Random

/**
 * Mesin AI Chat lintas-server (OpenAI-compatible API, konfigurasi global + aturan per-server).
 * - Hanya 1 sesi utama (owner) per server yang membalas.
 * - Konteks dapat menggabungkan pesan dari aturan lain & chat umum (berlabel).
 * - Output selalu dikunci ke `rule.sendPrefix` dan dibersihkan keras (tanpa `/`, newline, markdown).
 */
object AiChat {
    private val JSON_TYPE = "application/json; charset=utf-8".toMediaType()
    private val NICK_TOKEN_REGEX = Regex("\\.?[A-Za-z0-9_]{2,16}")
    private val MARKDOWN_REGEX = Regex("[*_`~]+")
    private val MULTI_SPACE_REGEX = Regex("\\s+")
    private const val MAX_HISTORY = 8
    private const val MAX_MC_SAFE = 240

    private val client = OkHttpClient.Builder()
        .connectTimeout(12, TimeUnit.SECONDS)
        .readTimeout(25, TimeUnit.SECONDS)
        .writeTimeout(15, TimeUnit.SECONDS)
        .build()

    private val exec = Executors.newSingleThreadScheduledExecutor { r ->
        Thread(r, "ai-chat").apply { isDaemon = true }
    }

    private data class HistEntry(val sender: String, val text: String)

    private val owners = ConcurrentHashMap<String, String>() // normalized serverKey -> sessionId
    private val ruleHistory = ConcurrentHashMap<String, ConcurrentHashMap<String, ArrayDeque<HistEntry>>>()
    private val publicHistory = ConcurrentHashMap<String, ArrayDeque<HistEntry>>()
    private val cooldowns = ConcurrentHashMap<String, Long>() // serverKey:ruleId -> lastTriggerMs
    private val inFlight = ConcurrentHashMap<String, Boolean>() // serverKey:ruleId -> busy

    private fun normKey(host: String, port: Int): String =
        "${host.trim().lowercase(Locale.ROOT)}:$port"

    fun isValidBaseUrl(raw: String): Boolean {
        val u = raw.trim()
        return u.startsWith("https://") || u.startsWith("http://")
    }

    private fun completionsUrl(baseUrl: String): String {
        val b = baseUrl.trim().trimEnd('/')
        return if (b.endsWith("/chat/completions")) b else "$b/chat/completions"
    }

    private fun resolveServer(session: BotSession): Server? {
        val all = Store.servers()
        val key = normKey(session.server.host, session.server.port)
        return all.firstOrNull { it.id == session.server.id }
            ?: all.firstOrNull { normKey(it.host, it.port) == key }
    }

    fun reconcileOwners(allSessions: List<BotSession>) {
        val byKey = allSessions.groupBy { normKey(it.server.host, it.server.port) }
        for (k in owners.keys.toList()) {
            val list = byKey[k]
            if (list.isNullOrEmpty() || list.none { it.isActive() }) {
                owners.remove(k)
            }
        }
        for ((k, list) in byKey) {
            val curId = owners[k]
            val cur = if (curId != null) list.firstOrNull { it.id == curId && it.isActive() } else null
            if (cur == null) {
                val next = list.firstOrNull { it.status.value == "online" }
                    ?: list.firstOrNull { it.isActive() }
                if (next != null) owners[k] = next.id
            }
        }
    }

    private fun isOwner(session: BotSession): Boolean {
        val k = normKey(session.server.host, session.server.port)
        val cur = owners[k]
        if (cur == session.id) return true
        if (cur == null && session.isActive()) {
            owners.putIfAbsent(k, session.id)
            return owners[k] == session.id
        }
        val ownerStillActive = Core.sessions.value.any { it.id == cur && it.isActive() }
        if (!ownerStillActive && session.isActive()) {
            owners[k] = session.id
            return true
        }
        return false
    }

    fun onStatus(session: BotSession, newStatus: String) {
        val k = normKey(session.server.host, session.server.port)
        if (newStatus == "offline" && !session.isWanted()) {
            owners.remove(k, session.id)
        }
    }

    fun clearSession(sessionId: String) {
        ruleHistory.remove(sessionId)
        publicHistory.remove(sessionId)
    }

    private fun pushRuleHistory(sessionId: String, ruleId: String, sender: String, text: String) {
        val map = ruleHistory.getOrPut(sessionId) { ConcurrentHashMap() }
        val q = map.getOrPut(ruleId) { ArrayDeque() }
        synchronized(q) {
            q.addLast(HistEntry(sender, text.take(200)))
            while (q.size > MAX_HISTORY) q.removeFirst()
        }
    }

    private fun pushPublicHistory(sessionId: String, line: String) {
        val q = publicHistory.getOrPut(sessionId) { ArrayDeque() }
        synchronized(q) {
            q.addLast(HistEntry("", line.take(200)))
            while (q.size > MAX_HISTORY) q.removeFirst()
        }
    }

    private fun snapshotRuleHistory(sessionId: String, ruleId: String): List<HistEntry> {
        val q = ruleHistory[sessionId]?.get(ruleId) ?: return emptyList()
        return synchronized(q) { q.toList() }
    }

    private fun snapshotPublicHistory(sessionId: String): List<HistEntry> {
        val q = publicHistory[sessionId] ?: return emptyList()
        return synchronized(q) { q.toList() }
    }

    private fun compileRuleRegex(raw: String): Regex? {
        val p = raw.trim()
        if (p.isEmpty()) return null
        val unwrapped = if (p.length >= 2 && p.startsWith("/") && p.endsWith("/")) {
            p.substring(1, p.length - 1)
        } else {
            p
        }
        return try {
            Regex(unwrapped, RegexOption.IGNORE_CASE)
        } catch (_: Throwable) {
            null
        }
    }

    private fun extractNick(rawSender: String): String {
        val cleaned = Ansi.strip(rawSender).trim()
        val tokens = NICK_TOKEN_REGEX.findAll(cleaned).map { it.value }.toList().asReversed()
        return tokens.firstOrNull { it.any { ch -> ch.isLetter() || ch == '_' } } ?: cleaned
    }

    private fun isSelfSender(rawSender: String, botUsername: String): Boolean {
        val botLower = botUsername.trim().lowercase(Locale.ROOT)
        if (botLower.isEmpty()) return false
        val nickLower = extractNick(rawSender).lowercase(Locale.ROOT)
        return nickLower == botLower
    }

    private fun isMentioned(msg: String, botUsername: String, aliasesCsv: String): Boolean {
        val lower = msg.lowercase(Locale.ROOT)
        val candidates = ArrayList<String>()
        if (botUsername.isNotBlank()) candidates.add(botUsername.trim().lowercase(Locale.ROOT))
        for (a in aliasesCsv.split(",")) {
            val t = a.trim().lowercase(Locale.ROOT)
            if (t.length >= 2) candidates.add(t)
        }
        return candidates.any { c ->
            val rx = Regex("(?i)(?:^|[^A-Za-z0-9_])" + Regex.escape(c) + "(?:$|[^A-Za-z0-9_])")
            rx.containsMatchIn(lower)
        }
    }

    private fun sanitizeReply(raw: String, maxChars: Int, prefix: String): String {
        var s = Ansi.strip(raw)
            .replace("\r", " ")
            .replace("\n", " ")
        s = MARKDOWN_REGEX.replace(s, "")
        s = MULTI_SPACE_REGEX.replace(s, " ").trim()
        // Buang tanda kutip pembungkus yang kadang ditambahkan model
        if (s.length >= 2 && s.startsWith('"') && s.endsWith('"')) {
            s = s.substring(1, s.length - 1).trim()
        }
        // Keamanan keras: blokir semua awalan `/` atau `\` agar AI tidak bisa mengeksekusi command MC
        s = s.trimStart('/', '\\', ' ')
        val budget = (MAX_MC_SAFE - prefix.length).coerceAtLeast(20)
        val cap = maxChars.coerceIn(20, budget)
        if (s.length > cap) {
            val cut = s.take(cap)
            val sp = cut.lastIndexOf(' ')
            s = if (sp > cap / 2) cut.substring(0, sp).trim() else cut.trim()
        }
        return s.trimStart('/', '\\', ' ')
    }

    fun onChat(session: BotSession, rawText: String, blocked: Boolean) {
        if (blocked) return
        if (!isOwner(session)) return
        val srv = resolveServer(session) ?: return
        val rules = srv.aiRules
        if (rules.isEmpty()) return

        val clean = Ansi.strip(rawText).replace("\r", "").trim()
        if (clean.isEmpty()) return

        val aiCfg = Store.appPrefs.value.ai
        val botName = session.account.username
        val srvKey = normKey(session.server.host, session.server.port)
        var matchedAnyRule = false

        for (rule in rules) {
            val rx = compileRuleRegex(rule.pattern) ?: continue
            val m = rx.find(clean) ?: continue
            if (m.groupValues.size < 3) continue
            val senderRaw = m.groupValues[1].trim()
            val msg = m.groupValues[2].trim()
            if (senderRaw.isEmpty() || msg.isEmpty()) continue
            matchedAnyRule = true
            pushRuleHistory(session.id, rule.id, extractNick(senderRaw), msg)

            if (!rule.enabled) continue
            if (isSelfSender(senderRaw, botName)) continue

            val senderNick = extractNick(senderRaw)
            val wl = rule.allowedSenders.split(",")
                .map { it.trim().lowercase(Locale.ROOT) }
                .filter { it.isNotEmpty() }
                .toSet()
            if (wl.isNotEmpty() && senderNick.lowercase(Locale.ROOT) !in wl) continue

            if (!isMentioned(msg, botName, rule.aliases)) continue
            if (aiCfg.apiKey.isBlank() || !isValidBaseUrl(aiCfg.baseUrl) || aiCfg.model.isBlank()) continue

            val cdKey = "$srvKey:${rule.id}"
            val now = System.currentTimeMillis()
            val cdMs = aiCfg.cooldownSec.coerceIn(3, 300) * 1000L
            val lastMs = cooldowns[cdKey] ?: 0L
            if (now - lastMs < cdMs) continue
            if (inFlight.putIfAbsent(cdKey, true) != null) continue
            cooldowns[cdKey] = now

            val allRules = rules
            val ruleLabel = rule.name.ifBlank { "AI" }
            val extraRuleSnaps = rule.includeContextRuleIds
                .filter { it != rule.id }
                .mapNotNull { cid ->
                    val rObj = allRules.firstOrNull { it.id == cid } ?: return@mapNotNull null
                    rObj.name.ifBlank { "Chat" } to snapshotRuleHistory(session.id, cid)
                }
            val curSnap = snapshotRuleHistory(session.id, rule.id)
            val pubSnap = if (rule.includePublicContext) snapshotPublicHistory(session.id) else emptyList()

            exec.execute {
                try {
                    val prompt = buildPrompt(aiCfg, rule, botName, ruleLabel, curSnap, extraRuleSnaps, pubSnap, senderNick, msg)
                    val (ok, replyRaw) = callOpenAiCompat(aiCfg, prompt)
                    if (!ok) {
                        Core.appLog("AI [$ruleLabel]: $replyRaw")
                        return@execute
                    }
                    val safeReply = sanitizeReply(replyRaw, aiCfg.maxReplyChars, rule.sendPrefix)
                    if (safeReply.isBlank()) return@execute

                    if (rule.mode == "auto") {
                        val delayMs = Random.nextLong(1800L, 3800L)
                        Thread.sleep(delayMs)
                        if (session.status.value == "online") {
                            val outLine = rule.sendPrefix + safeReply
                            session.send(outLine)
                            if (rule.webhookId.isNotBlank()) {
                                DiscordRelay.sendAiLog(
                                    session = session,
                                    webhookId = rule.webhookId,
                                    ruleName = ruleLabel,
                                    isAuto = true,
                                    senderName = senderNick,
                                    incomingMsg = msg,
                                    aiReply = outLine,
                                )
                            }
                        }
                    } else {
                        if (rule.webhookId.isNotBlank()) {
                            DiscordRelay.sendAiLog(
                                session = session,
                                webhookId = rule.webhookId,
                                ruleName = ruleLabel,
                                isAuto = false,
                                senderName = senderNick,
                                incomingMsg = msg,
                                aiReply = rule.sendPrefix + safeReply,
                            )
                        } else {
                            Core.appLog("AI Draft [$ruleLabel] -> $senderNick: $safeReply")
                        }
                    }
                } catch (e: Throwable) {
                    Core.appLog("AI [$ruleLabel]: ${e.javaClass.simpleName}")
                } finally {
                    inFlight.remove(cdKey)
                }
            }
        }

        if (!matchedAnyRule) {
            pushPublicHistory(session.id, clean)
        }
    }

    private fun buildPrompt(
        aiCfg: AiConfig,
        rule: AiRule,
        botName: String,
        ruleLabel: String,
        curSnap: List<HistEntry>,
        extraRuleSnaps: List<Pair<String, List<HistEntry>>>,
        pubSnap: List<HistEntry>,
        senderNick: String,
        triggerMsg: String,
    ): JSONArray {
        val basePersona = rule.promptOverride.trim().ifBlank { aiCfg.systemPrompt.trim() }
            .ifBlank { "Kamu adalah pemain Minecraft biasa. Jawab singkat (1 kalimat), santai bahasa Indonesia, tanpa markdown, tanpa perintah slash (/)." }
        val sysText = buildString {
            append(basePersona)
            append("\nUsername Minecraft kamu: $botName.")
            append("\nJawab HANYA isi teks balasannya saja (jangan tulis ulang username kamu, jangan pakai prefix command seperti /. atau /p, dan jangan pernah mulai dengan /).")
            append("\nMaksimal ${aiCfg.maxReplyChars.coerceIn(20, 200)} karakter.")
        }

        val ctxSb = StringBuilder()
        if (pubSnap.isNotEmpty()) {
            ctxSb.append("Konteks tambahan [Chat Umum] (referensi saja):\n")
            for (h in pubSnap) ctxSb.append("[Umum] ").append(h.text).append('\n')
            ctxSb.append('\n')
        }
        for ((lbl, entries) in extraRuleSnaps) {
            if (entries.isEmpty()) continue
            ctxSb.append("Konteks tambahan [$lbl] (referensi saja):\n")
            for (h in entries) ctxSb.append("[$lbl] ").append(h.sender).append(": ").append(h.text).append('\n')
            ctxSb.append('\n')
        }
        ctxSb.append("Riwayat [$ruleLabel]:\n")
        for (h in curSnap) {
            ctxSb.append("[$ruleLabel] ").append(h.sender).append(": ").append(h.text).append('\n')
        }
        ctxSb.append("\nPesan terbaru yang wajib kamu balas ada di [$ruleLabel] dari $senderNick: \"$triggerMsg\"")

        return JSONArray()
            .put(JSONObject().put("role", "system").put("content", sysText))
            .put(JSONObject().put("role", "user").put("content", ctxSb.toString()))
    }

    private fun callOpenAiCompat(aiCfg: AiConfig, messages: JSONArray): Pair<Boolean, String> {
        val url = completionsUrl(aiCfg.baseUrl)
        val bodyJson = JSONObject()
            .put("model", aiCfg.model.trim())
            .put("messages", messages)
            .put("temperature", 0.7)
            .put("max_tokens", 120)
            .toString()

        val req = Request.Builder()
            .url(url)
            .addHeader("Authorization", "Bearer ${aiCfg.apiKey.trim()}")
            .addHeader("Content-Type", "application/json")
            .post(bodyJson.toRequestBody(JSON_TYPE))
            .build()

        return try {
            client.newCall(req).execute().use { resp ->
                val rawBody = try { resp.body?.string().orEmpty() } catch (_: Throwable) { "" }
                if (!resp.isSuccessful) {
                    val errMsg = try {
                        JSONObject(rawBody).optJSONObject("error")?.optString("message").orEmpty()
                    } catch (_: Throwable) { "" }
                    return false to ("HTTP ${resp.code}" + if (errMsg.isNotBlank()) ": ${errMsg.take(80)}" else "")
                }
                val root = JSONObject(rawBody)
                val choice = root.optJSONArray("choices")?.optJSONObject(0)
                val text = choice?.optJSONObject("message")?.optString("content").orEmpty().trim()
                if (text.isBlank()) false to "Balasan kosong dari API" else true to text
            }
        } catch (e: Throwable) {
            false to e.javaClass.simpleName
        }
    }

    fun testConnection(cfg: AiConfig, onResult: (Boolean, String) -> Unit) {
        if (cfg.apiKey.isBlank()) {
            onResult(false, "API Key belum diisi")
            return
        }
        if (!isValidBaseUrl(cfg.baseUrl)) {
            onResult(false, "Base URL tidak valid")
            return
        }
        if (cfg.model.isBlank()) {
            onResult(false, "Model belum diisi")
            return
        }
        exec.execute {
            val msgs = JSONArray()
                .put(JSONObject().put("role", "user").put("content", "Balas singkat: OK"))
            val res = callOpenAiCompat(cfg, msgs)
            onResult(res.first, res.second.take(80))
        }
    }
}
