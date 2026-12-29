package com.azalea.app

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Badge
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.Checkbox
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import java.util.UUID

@Composable
fun HomeScreen(
    tab: Int,
    onTab: (Int) -> Unit,
    servers: List<Server>,
    accounts: List<Account>,
    selectedId: String,
    onSelectAccount: (String) -> Unit,
    onSaveAccount: (Account) -> Unit,
    onDeleteAccount: (String) -> Unit,
    onConnect: (Server, Account) -> Unit,
    onEditServer: (Server?) -> Unit,
    onOpenSession: (String) -> Unit,
    onModuleSettings: (String) -> Unit,
) {
    val info by Core.info.collectAsState()
    val bad by Core.infoBad.collectAsState()
    val status by Core.status.collectAsState()
    val sessions by Core.sessions.collectAsState()
    val summary by Core.activeSummary.collectAsState()
    val activeCount = summary.first
    val onlineCount = summary.second
    val mcVer by Modules.mcVersion.collectAsState()
    val mcProto by Modules.mcProtocol.collectAsState()
    var showLog by remember { mutableStateOf(false) }
    var needAccount by remember { mutableStateOf(false) }
    var nowMs by remember { mutableStateOf(System.currentTimeMillis()) }

    LaunchedEffect(onlineCount) {
        if (onlineCount > 0) {
            while (true) {
                nowMs = System.currentTimeMillis()
                delay(1000L)
            }
        }
    }

    Column(Modifier.fillMaxSize()) {
        Row(
            Modifier.fillMaxWidth().padding(start = 16.dp, end = 8.dp, top = 12.dp, bottom = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(Modifier.weight(1f)) {
                Text("Azalea", style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)
                val protoInfo = if (mcVer.isNotBlank()) " · MC $mcVer" + (if (mcProto > 0) " (#$mcProto)" else "") else ""
                Text(
                    info + protoInfo,
                    style = MaterialTheme.typography.bodySmall,
                    color = if (bad) AzaleaPalette.Danger else AzaleaPalette.TextMuted,
                )
            }
            TextButton(onClick = { showLog = true }) { Text("Log") }
        }
        if (activeCount > 0 && tab != 2) {
            val single = if (activeCount == 1) sessions.firstOrNull { it.isActive() } else null
            val singleStatus = if (single != null) single.status.collectAsState().value else status
            val singleSince = if (single != null) single.onlineSinceMs.collectAsState().value else null
            val uptime = if (single != null && singleStatus == "online" && singleSince != null) {
                " · ${formatDuration(nowMs - singleSince)}"
            } else {
                ""
            }
            val bannerTitle = single?.server?.name ?: "$activeCount sesi aktif"
            val bannerSub = if (single != null) {
                statusLabel(singleStatus) + " · " + single.account.username + uptime
            } else {
                "$onlineCount online dari $activeCount sesi"
            }
            Surface(
                Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp),
                shape = RoundedCornerShape(12.dp),
                color = AzaleaPalette.CardAlt,
                border = BorderStroke(1.dp, if (onlineCount > 0) AzaleaPalette.Emerald else AzaleaPalette.Border),
            ) {
                Row(Modifier.padding(12.dp), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text(
                            bannerTitle,
                            style = MaterialTheme.typography.titleMedium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            bannerSub,
                            style = MaterialTheme.typography.bodySmall,
                            color = if (onlineCount > 0) AzaleaPalette.Emerald else AzaleaPalette.TextMuted,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    Spacer(Modifier.width(8.dp))
                    if (single != null) {
                        OutlinedButton(
                            onClick = { single.disconnect() },
                            contentPadding = PaddingValues(horizontal = 10.dp, vertical = 0.dp),
                            border = BorderStroke(1.dp, AzaleaPalette.Border),
                        ) {
                            Text("Putus", color = AzaleaPalette.Danger, fontSize = 12.sp)
                        }
                        Spacer(Modifier.width(6.dp))
                        Button(
                            onClick = { onOpenSession(single.id) },
                            contentPadding = PaddingValues(horizontal = 14.dp, vertical = 0.dp),
                        ) { Text("Buka", fontSize = 12.sp) }
                    } else {
                        Button(
                            onClick = { onTab(2) },
                            contentPadding = PaddingValues(horizontal = 14.dp, vertical = 0.dp),
                        ) { Text("Lihat Sesi", fontSize = 12.sp) }
                    }
                }
            }
        }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            when (tab) {
                0 -> AccountsPage(accounts, selectedId, onSelectAccount, onSaveAccount, onDeleteAccount)
                1 -> ServersPage(
                    servers = servers,
                    onConnect = { sv ->
                        val acc = accounts.firstOrNull { it.id == selectedId }
                        if (acc == null) needAccount = true else onConnect(sv, acc)
                    },
                    onEdit = onEditServer,
                )
                2 -> SessionsPage(
                    sessions = sessions,
                    nowMs = nowMs,
                    onOpen = onOpenSession,
                    onGoServers = { onTab(1) },
                )
                3 -> ModulesPage(onModuleSettings)
                else -> SettingsPage()
            }
        }
        NavigationBar(containerColor = AzaleaPalette.Surface) {
            NavigationBarItem(
                selected = tab == 0,
                onClick = { onTab(0) },
                icon = { Icon(AzaleaIcons.Account, contentDescription = "Akun", modifier = Modifier.size(22.dp)) },
                label = { Text("Akun", maxLines = 1) },
            )
            NavigationBarItem(
                selected = tab == 1,
                onClick = { onTab(1) },
                icon = { Icon(AzaleaIcons.Server, contentDescription = "Server", modifier = Modifier.size(22.dp)) },
                label = { Text("Server", maxLines = 1) },
            )
            NavigationBarItem(
                selected = tab == 2,
                onClick = { onTab(2) },
                icon = {
                    BadgedBox(
                        badge = {
                            if (activeCount > 0) {
                                Badge(
                                    containerColor = if (onlineCount > 0) AzaleaPalette.Emerald else AzaleaPalette.BorderSelected,
                                    contentColor = Color.Black,
                                ) { Text(activeCount.toString(), fontSize = 10.sp) }
                            }
                        },
                    ) {
                        Icon(AzaleaIcons.Sessions, contentDescription = "Sesi", modifier = Modifier.size(22.dp))
                    }
                },
                label = { Text("Sesi", maxLines = 1) },
            )
            NavigationBarItem(
                selected = tab == 3,
                onClick = { onTab(3) },
                icon = { Icon(AzaleaIcons.Modules, contentDescription = "Modul", modifier = Modifier.size(22.dp)) },
                label = { Text("Modul", maxLines = 1) },
            )
            NavigationBarItem(
                selected = tab == 4,
                onClick = { onTab(4) },
                icon = { Icon(AzaleaIcons.Settings, contentDescription = "Setelan", modifier = Modifier.size(22.dp)) },
                label = { Text("Setelan", maxLines = 1) },
            )
        }
    }
    if (showLog) {
        AlertDialog(
            onDismissRequest = { showLog = false },
            title = { Text("Log") },
            text = { LogBox(Modifier.fillMaxWidth().height(360.dp)) },
            confirmButton = { TextButton(onClick = { showLog = false }) { Text("Tutup") } },
        )
    }
    if (needAccount) {
        AlertDialog(
            onDismissRequest = { needAccount = false },
            title = { Text("Pilih akun dulu") },
            text = { Text("Belum ada akun yang dipilih. Tambah atau pilih username di tab Akun.") },
            confirmButton = { TextButton(onClick = { needAccount = false; onTab(0) }) { Text("Ke tab Akun") } },
            dismissButton = { TextButton(onClick = { needAccount = false }) { Text("Batal") } },
        )
    }
}

@Composable
private fun AccountsPage(
    accounts: List<Account>,
    selectedId: String,
    onSelect: (String) -> Unit,
    onSave: (Account) -> Unit,
    onDelete: (String) -> Unit,
) {
    var adding by remember { mutableStateOf(false) }
    var editing by remember { mutableStateOf<Account?>(null) }
    val hashVer by TexCache.hashVersion.collectAsState()
    val players by Core.players.collectAsState()

    Box(Modifier.fillMaxSize()) {
        LazyColumn(
            Modifier.fillMaxSize().padding(horizontal = 12.dp),
            contentPadding = PaddingValues(top = 8.dp, bottom = 96.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            item {
                Text(
                    "Akun: pilih username yang dipakai untuk join",
                    style = MaterialTheme.typography.bodyMedium,
                    color = AzaleaPalette.TextMuted,
                )
            }
            if (accounts.isEmpty()) item {
                Text("Belum ada akun. Tekan + untuk menambah username.", Modifier.padding(vertical = 16.dp))
            }
            items(accounts, key = { it.id }) { a ->
                val liveHash = remember(a.username, hashVer, players) {
                    players.firstOrNull { it.name.equals(a.username, ignoreCase = true) }?.hash
                        ?: TexCache.knownHashFor(a.username)
                }
                val isSelected = a.id == selectedId
                Card(
                    modifier = Modifier.fillMaxWidth().clickable { onSelect(a.id) },
                    shape = RoundedCornerShape(10.dp),
                    colors = CardDefaults.cardColors(
                        containerColor = if (isSelected) AzaleaPalette.CardSelected else AzaleaPalette.Card,
                    ),
                    border = BorderStroke(1.dp, if (isSelected) AzaleaPalette.BorderSelected else AzaleaPalette.Border),
                ) {
                    Row(Modifier.padding(12.dp), verticalAlignment = Alignment.CenterVertically) {
                        PlayerHead(name = a.username, hash = liveHash, size = 44.dp)
                        Spacer(Modifier.width(12.dp))
                        Column(Modifier.weight(1f)) {
                            Text(a.username, style = MaterialTheme.typography.titleMedium)
                            if (isSelected) {
                                Text("Dipakai", style = MaterialTheme.typography.bodySmall, color = AzaleaPalette.Emerald)
                            }
                        }
                        TextButton(onClick = { editing = a }) { Text("Ubah") }
                        RadioButton(selected = isSelected, onClick = { onSelect(a.id) })
                    }
                }
            }
        }
        FloatingActionButton(
            onClick = { adding = true },
            modifier = Modifier.align(Alignment.BottomEnd).padding(16.dp),
            containerColor = AzaleaPalette.Emerald,
            contentColor = Color(0xFF052E1E),
        ) {
            Icon(AzaleaIcons.Add, contentDescription = "Tambah Akun", modifier = Modifier.size(24.dp))
        }
    }
    if (adding) {
        AccountDialog(
            account = null,
            onSave = { onSave(it); adding = false },
            onDelete = { },
            onDismiss = { adding = false },
        )
    }
    editing?.let { acc ->
        AccountDialog(
            account = acc,
            onSave = { onSave(it); editing = null },
            onDelete = { onDelete(it); editing = null },
            onDismiss = { editing = null },
        )
    }
}

@Composable
private fun AccountDialog(
    account: Account?,
    onSave: (Account) -> Unit,
    onDelete: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    var name by remember { mutableStateOf(account?.username ?: "") }
    val valid = Regex("^[A-Za-z0-9_]{3,16}$").matches(name)
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(if (account == null) "Akun baru" else "Ubah akun") },
        text = {
            OutlinedTextField(
                name, { name = it.trim() }, label = { Text("Username") }, singleLine = true,
                isError = name.isNotEmpty() && !valid,
                supportingText = { Text("3-16 karakter: huruf, angka, garis bawah") },
                modifier = Modifier.fillMaxWidth(),
            )
        },
        confirmButton = {
            TextButton(enabled = valid, onClick = { onSave(Account(account?.id ?: UUID.randomUUID().toString(), name)) }) {
                Text("Simpan")
            }
        },
        dismissButton = {
            Row {
                if (account != null) TextButton(onClick = { onDelete(account.id) }) { Text("Hapus", color = AzaleaPalette.Danger) }
                TextButton(onClick = onDismiss) { Text("Batal") }
            }
        },
    )
}

@Composable
private fun ServersPage(servers: List<Server>, onConnect: (Server) -> Unit, onEdit: (Server?) -> Unit) {
    val status = remember { mutableStateMapOf<String, ServerStatus>() }
    var tick by remember { mutableIntStateOf(0) }
    LaunchedEffect(servers, tick) {
        while (true) {
            coroutineScope {
                for (sv in servers) launch { status[sv.id] = ServerPing.ping(sv.host, sv.port) }
            }
            delay(30_000)
        }
    }
    Box(Modifier.fillMaxSize()) {
        LazyColumn(
            Modifier.fillMaxSize().padding(horizontal = 12.dp),
            contentPadding = PaddingValues(top = 8.dp, bottom = 96.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            item {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text("Ketuk server untuk join", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium, color = AzaleaPalette.TextMuted)
                    TextButton(onClick = { status.clear(); tick++ }) { Text("Segarkan") }
                }
            }
            if (servers.isEmpty()) item { Text("Belum ada server. Tekan + untuk menambah.", Modifier.padding(vertical = 16.dp)) }
            items(servers, key = { it.id }) { sv ->
                ServerRow(sv, status[sv.id], onClick = { onConnect(sv) }, onEdit = { onEdit(sv) })
            }
        }
        FloatingActionButton(
            onClick = { onEdit(null) },
            modifier = Modifier.align(Alignment.BottomEnd).padding(16.dp),
            containerColor = AzaleaPalette.Emerald,
            contentColor = Color(0xFF052E1E),
        ) {
            Icon(AzaleaIcons.Add, contentDescription = "Tambah Server", modifier = Modifier.size(24.dp))
        }
    }
}

@Composable
private fun ServerRow(sv: Server, st: ServerStatus?, onClick: () -> Unit, onEdit: () -> Unit) {
    val shape = RoundedCornerShape(10.dp)
    Row(
        Modifier.fillMaxWidth().clip(shape).background(AzaleaPalette.Card).border(1.dp, AzaleaPalette.Border, shape)
            .clickable { onClick() }.padding(10.dp),
        verticalAlignment = Alignment.Top,
    ) {
        Box(
            Modifier.size(56.dp).clip(RoundedCornerShape(6.dp)).background(AzaleaPalette.CardAlt),
            contentAlignment = Alignment.Center,
        ) {
            if (st?.favicon != null) Image(st.favicon, null, Modifier.size(56.dp), filterQuality = FilterQuality.None)
            else Text(if (st == null) "…" else if (st.online) "MC" else "×", color = AzaleaPalette.TextMuted, fontSize = 16.sp, fontWeight = FontWeight.Bold)
        }
        Spacer(Modifier.width(10.dp))
        Column(Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(sv.name, Modifier.weight(1f), color = AzaleaPalette.TextPrimary, fontSize = 15.sp, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (st != null && st.online) {
                    Text("${st.players}/${st.maxPlayers}", color = AzaleaPalette.TextMuted, fontSize = 12.sp)
                    Spacer(Modifier.width(6.dp))
                    PingBars(st.latencyMs)
                }
            }
            when {
                st == null -> Text("Memeriksa server…", color = AzaleaPalette.TextMuted, fontSize = 12.sp)
                st.online -> Text(
                    if (st.motd.text.isBlank()) AnnotatedString("(tanpa MOTD)") else st.motd,
                    color = AzaleaPalette.TextMuted, fontSize = 12.sp, maxLines = 2, overflow = TextOverflow.Ellipsis, lineHeight = 15.sp,
                )
                else -> Text("Tidak bisa terhubung (${st.error})", color = AzaleaPalette.Danger, fontSize = 12.sp)
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                val ver = if (st != null && st.online && st.versionName.isNotBlank()) st.versionName else "Azalea Core"
                Text(
                    "${sv.host}:${sv.port} · $ver" + if (st != null && st.online && st.latencyMs >= 0) " · ${st.latencyMs} ms" else "",
                    Modifier.weight(1f), color = AzaleaPalette.TextMuted, fontSize = 11.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
                TextButton(onClick = onEdit, contentPadding = PaddingValues(horizontal = 8.dp, vertical = 0.dp)) {
                    Text("Ubah", fontSize = 12.sp)
                }
            }
        }
    }
}

@Composable
private fun PingBars(ms: Int) {
    val level = when { ms < 0 -> 1; ms < 150 -> 5; ms < 300 -> 4; ms < 600 -> 3; ms < 1000 -> 2; else -> 1 }
    val on = if (level >= 4) AzaleaPalette.Emerald else if (level == 3) AzaleaPalette.Warning else AzaleaPalette.Danger
    Row(verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(1.5.dp)) {
        for (i in 1..5) Box(Modifier.width(3.dp).height((3 + i * 2).dp).background(if (i <= level) on else AzaleaPalette.Border))
    }
}

@Composable
fun EditServerScreen(server: Server?, onSave: (Server) -> Unit, onDelete: (String) -> Unit, onCancel: () -> Unit) {
    var name by remember { mutableStateOf(server?.name ?: "") }
    var host by remember { mutableStateOf(server?.host ?: "") }
    var port by remember { mutableStateOf((server?.port ?: 25565).toString()) }
    var webhooks by remember { mutableStateOf(server?.discordWebhooks ?: emptyList()) }
    var aiRules by remember { mutableStateOf(server?.aiRules ?: emptyList()) }
    var editingAiRule by remember { mutableStateOf<AiRule?>(null) }
    var showAiRuleDialog by remember { mutableStateOf(false) }
    var editingWebhook by remember { mutableStateOf<DiscordWebhook?>(null) }
    var showWebhookDialog by remember { mutableStateOf(false) }
    val testStatus = remember { mutableStateMapOf<String, String>() }
    val mainHandler = remember { android.os.Handler(android.os.Looper.getMainLooper()) }
    val mcVer by Modules.mcVersion.collectAsState()
    val mcProto by Modules.mcProtocol.collectAsState()

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(if (server == null) "Server baru" else "Ubah server", style = MaterialTheme.typography.titleLarge)
        OutlinedTextField(name, { name = it }, label = { Text("Nama server") }, singleLine = true, modifier = Modifier.fillMaxWidth())
        OutlinedTextField(
            value = host,
            onValueChange = { raw ->
                val trimmed = raw.trim()
                val idx = trimmed.lastIndexOf(':')
                if (idx > 0 && idx < trimmed.length - 1) {
                    val maybePort = trimmed.substring(idx + 1)
                    if (maybePort.all { it.isDigit() }) {
                        host = trimmed.substring(0, idx)
                        port = maybePort
                        return@OutlinedTextField
                    }
                }
                host = trimmed
            },
            label = { Text("Alamat (IP / domain, bisa tempel host:port)") },
            singleLine = true,
            modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(port, { port = it.filter(Char::isDigit) }, label = { Text("Port") }, singleLine = true, modifier = Modifier.fillMaxWidth())
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(10.dp),
            color = AzaleaPalette.Card,
            border = BorderStroke(1.dp, AzaleaPalette.Border),
        ) {
            Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text("Versi Klien (Core Aktif)", style = MaterialTheme.typography.labelMedium, color = AzaleaPalette.Emerald)
                val protoDesc = if (mcVer.isNotBlank()) {
                    "Minecraft $mcVer" + if (mcProto > 0) " (Protokol $mcProto)" else ""
                } else {
                    "Ditentukan oleh Azalea Core yang terpasang"
                }
                Text(protoDesc, style = MaterialTheme.typography.bodyMedium)
                Text(
                    "Versi protokol dikunci pada binary azalea-core. Server proxy modern (ViaVersion) tetap bisa dimasuki otomatis.",
                    style = MaterialTheme.typography.bodySmall,
                    color = AzaleaPalette.TextMuted,
                )
            }
        }
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(10.dp),
            color = AzaleaPalette.Card,
            border = BorderStroke(1.dp, AzaleaPalette.Border),
        ) {
            Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text(
                            "Discord Webhook (${webhooks.size})",
                            style = MaterialTheme.typography.titleSmall,
                        )
                        Text(
                            "Hanya 1 sesi utama per server yang mengirim (oper otomatis jika putus). Bisa tambah beberapa channel dengan filter sendiri.",
                            style = MaterialTheme.typography.bodySmall,
                            color = AzaleaPalette.TextMuted,
                        )
                    }
                    Spacer(Modifier.width(8.dp))
                    OutlinedButton(
                        onClick = {
                            editingWebhook = null
                            showWebhookDialog = true
                        },
                        contentPadding = PaddingValues(horizontal = 10.dp, vertical = 0.dp),
                    ) { Text("+ Tambah", fontSize = 12.sp) }
                }
                if (webhooks.isEmpty()) {
                    Text(
                        "Belum ada webhook untuk server ini.",
                        style = MaterialTheme.typography.bodySmall,
                        color = AzaleaPalette.TextMuted,
                    )
                } else {
                    for (wh in webhooks) {
                        val valid = DiscordRelay.isValidWebhookUrl(wh.url)
                        val modeTags = buildList {
                            if (wh.sendStatus) add("Status")
                            if (wh.sendChat) add("Chat")
                            if (wh.sendJoinLeave) add("Join/Leave")
                            if (wh.filters.isNotEmpty()) add("${wh.filters.size} filter")
                        }.joinToString(" · ").ifEmpty { "Tidak ada event" }
                        Surface(
                            modifier = Modifier.fillMaxWidth(),
                            shape = RoundedCornerShape(8.dp),
                            color = AzaleaPalette.CardAlt,
                            border = BorderStroke(1.dp, if (!valid && wh.enabled) AzaleaPalette.Danger else AzaleaPalette.Border),
                        ) {
                            Column(Modifier.padding(10.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    Column(Modifier.weight(1f)) {
                                        Text(
                                            wh.name.ifBlank { "Webhook" },
                                            style = MaterialTheme.typography.bodyMedium,
                                            fontWeight = FontWeight.Medium,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        Text(
                                            modeTags,
                                            style = MaterialTheme.typography.bodySmall,
                                            color = AzaleaPalette.TextMuted,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        if (wh.filters.isNotEmpty()) {
                                            Text(
                                                wh.filters.joinToString(", ") { it.name.ifBlank { it.type } },
                                                style = MaterialTheme.typography.bodySmall,
                                                color = AzaleaPalette.Emerald,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                        }
                                        val ts = testStatus[wh.id]
                                        if (!ts.isNullOrBlank()) {
                                            Text(
                                                "Tes: $ts",
                                                style = MaterialTheme.typography.bodySmall,
                                                color = if (ts == "OK") AzaleaPalette.Emerald else AzaleaPalette.Danger,
                                            )
                                        } else if (!valid) {
                                            Text(
                                                "URL webhook Discord tidak valid",
                                                style = MaterialTheme.typography.bodySmall,
                                                color = AzaleaPalette.Danger,
                                            )
                                        }
                                    }
                                    Switch(
                                        checked = wh.enabled,
                                        onCheckedChange = { en ->
                                            webhooks = webhooks.map { if (it.id == wh.id) it.copy(enabled = en) else it }
                                        },
                                    )
                                }
                                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                    TextButton(
                                        onClick = {
                                            editingWebhook = wh
                                            showWebhookDialog = true
                                        },
                                        contentPadding = PaddingValues(horizontal = 8.dp, vertical = 0.dp),
                                    ) { Text("Ubah", fontSize = 12.sp) }
                                    TextButton(
                                        onClick = {
                                            testStatus[wh.id] = "mengirim..."
                                            DiscordRelay.sendTest(wh, name.trim().ifBlank { host }) { ok, msg ->
                                                mainHandler.post { testStatus[wh.id] = if (ok) "OK" else msg }
                                            }
                                        },
                                        enabled = valid,
                                        contentPadding = PaddingValues(horizontal = 8.dp, vertical = 0.dp),
                                    ) { Text("Tes", fontSize = 12.sp) }
                                    TextButton(
                                        onClick = {
                                            webhooks = webhooks.filterNot { it.id == wh.id }
                                            testStatus.remove(wh.id)
                                        },
                                        contentPadding = PaddingValues(horizontal = 8.dp, vertical = 0.dp),
                                    ) { Text("Hapus", fontSize = 12.sp, color = AzaleaPalette.Danger) }
                                }
                            }
                        }
                    }
                }
            }
        }
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(10.dp),
            color = AzaleaPalette.Card,
            border = BorderStroke(1.dp, AzaleaPalette.Border),
        ) {
            Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text(
                            "Aturan AI Chat (${aiRules.size})",
                            style = MaterialTheme.typography.titleSmall,
                        )
                        Text(
                            "Kosongkan jika tidak dipakai di server ini. API Key & Model diatur di Settings.",
                            style = MaterialTheme.typography.bodySmall,
                            color = AzaleaPalette.TextMuted,
                        )
                    }
                    Spacer(Modifier.width(8.dp))
                    OutlinedButton(
                        onClick = {
                            editingAiRule = null
                            showAiRuleDialog = true
                        },
                        contentPadding = PaddingValues(horizontal = 10.dp, vertical = 0.dp),
                    ) { Text("+ Tambah", fontSize = 12.sp) }
                }
                if (aiRules.isNotEmpty()) {
                    for (rule in aiRules) {
                        val modeLabel = if (rule.mode == "auto") "Auto-kirim" else "Draft Discord"
                        val pfxLabel = if (rule.sendPrefix.isBlank()) "Chat biasa" else "Prefix: ${rule.sendPrefix.trim()}"
                        val whLabel = webhooks.firstOrNull { it.id == rule.webhookId }?.name?.ifBlank { "Webhook" } ?: "Tanpa webhook"
                        Surface(
                            modifier = Modifier.fillMaxWidth(),
                            shape = RoundedCornerShape(8.dp),
                            color = AzaleaPalette.CardAlt,
                            border = BorderStroke(1.dp, AzaleaPalette.Border),
                        ) {
                            Column(Modifier.padding(10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    Column(Modifier.weight(1f)) {
                                        Text(
                                            rule.name.ifBlank { "Aturan AI" },
                                            style = MaterialTheme.typography.bodyMedium,
                                            fontWeight = FontWeight.Medium,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        Text(
                                            "$modeLabel · $pfxLabel · $whLabel",
                                            style = MaterialTheme.typography.bodySmall,
                                            color = if (rule.mode == "auto") AzaleaPalette.Emerald else AzaleaPalette.TextMuted,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                    Switch(
                                        checked = rule.enabled,
                                        onCheckedChange = { en ->
                                            aiRules = aiRules.map { if (it.id == rule.id) it.copy(enabled = en) else it }
                                        },
                                    )
                                }
                                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                    TextButton(
                                        onClick = {
                                            editingAiRule = rule
                                            showAiRuleDialog = true
                                        },
                                        contentPadding = PaddingValues(horizontal = 8.dp, vertical = 0.dp),
                                    ) { Text("Ubah", fontSize = 12.sp) }
                                    TextButton(
                                        onClick = { aiRules = aiRules.filterNot { it.id == rule.id } },
                                        contentPadding = PaddingValues(horizontal = 8.dp, vertical = 0.dp),
                                    ) { Text("Hapus", fontSize = 12.sp, color = AzaleaPalette.Danger) }
                                }
                            }
                        }
                    }
                }
            }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(
                onClick = {
                    onSave(
                        Server(
                            id = server?.id ?: UUID.randomUUID().toString(),
                            name = name.trim().ifBlank { host },
                            host = host,
                            port = port.toIntOrNull() ?: 25565,
                            version = mcVer.ifBlank { server?.version ?: "auto" },
                            discordWebhooks = webhooks,
                            aiRules = aiRules,
                        )
                    )
                },
                enabled = host.isNotBlank(),
            ) { Text("Simpan") }
            OutlinedButton(onClick = onCancel) { Text("Batal") }
            if (server != null) TextButton(onClick = { onDelete(server.id) }) { Text("Hapus", color = AzaleaPalette.Danger) }
        }
    }
    if (showAiRuleDialog) {
        AiRuleEditorDialog(
            initial = editingAiRule,
            allRules = aiRules,
            webhooks = webhooks,
            onDismiss = { showAiRuleDialog = false },
            onSave = { saved ->
                val exists = aiRules.any { it.id == saved.id }
                aiRules = if (exists) aiRules.map { if (it.id == saved.id) saved else it } else aiRules + saved
                showAiRuleDialog = false
            },
        )
    }
    if (showWebhookDialog) {
        WebhookEditorDialog(
            initial = editingWebhook,
            onDismiss = { showWebhookDialog = false },
            onSave = { saved ->
                val exists = webhooks.any { it.id == saved.id }
                webhooks = if (exists) webhooks.map { if (it.id == saved.id) saved else it } else webhooks + saved
                testStatus.remove(saved.id)
                showWebhookDialog = false
            },
        )
    }
}

@Composable
private fun WebhookEditorDialog(
    initial: DiscordWebhook?,
    onDismiss: () -> Unit,
    onSave: (DiscordWebhook) -> Unit,
) {
    var whName by remember(initial) { mutableStateOf(initial?.name ?: "") }
    var url by remember(initial) { mutableStateOf(initial?.url ?: "") }
    var enabled by remember(initial) { mutableStateOf(initial?.enabled ?: true) }
    var sendStatus by remember(initial) { mutableStateOf(initial?.sendStatus ?: true) }
    var sendChat by remember(initial) { mutableStateOf(initial?.sendChat ?: true) }
    var sendShowItems by remember(initial) { mutableStateOf(initial?.sendShowItems ?: true) }
    var sendJoinLeave by remember(initial) { mutableStateOf(initial?.sendJoinLeave ?: false) }
    var joinLeaveFilter by remember(initial) { mutableStateOf(initial?.joinLeaveFilter ?: "") }
    var onlyUnblocked by remember(initial) { mutableStateOf(initial?.onlyWhenUnblocked ?: true) }
    var filters by remember(initial) { mutableStateOf(initial?.filters ?: emptyList()) }
    var editingFilter by remember { mutableStateOf<DiscordFilter?>(null) }
    var showFilterDialog by remember { mutableStateOf(false) }
    val urlOk = DiscordRelay.isValidWebhookUrl(url)

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(if (initial == null) "Tambah Webhook Discord" else "Ubah Webhook Discord") },
        text = {
            Column(
                Modifier.fillMaxWidth().verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                OutlinedTextField(
                    value = whName,
                    onValueChange = { whName = it },
                    label = { Text("Nama label / channel (mis. #public)") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = url,
                    onValueChange = { url = it.trim() },
                    label = { Text("Webhook URL Discord") },
                    singleLine = true,
                    isError = url.isNotBlank() && !urlOk,
                    supportingText = if (url.isNotBlank() && !urlOk) {
                        { Text("Harus diawali https://discord.com/api/webhooks/...") }
                    } else null,
                    modifier = Modifier.fillMaxWidth(),
                )
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text("Aktif", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                    Switch(checked = enabled, onCheckedChange = { enabled = it })
                }
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text("Kirim status (online/offline/relog)", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                    Switch(checked = sendStatus, onCheckedChange = { sendStatus = it })
                }
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text("Kirim player join/leave (embed)", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                    Switch(checked = sendJoinLeave, onCheckedChange = { sendJoinLeave = it })
                }
                if (sendJoinLeave) {
                    OutlinedTextField(
                        value = joinLeaveFilter,
                        onValueChange = { joinLeaveFilter = it },
                        label = { Text("Pantau nick tertentu (pisah koma, kosong=semua)") },
                        placeholder = { Text("Budi, Admin1") },
                        modifier = Modifier.fillMaxWidth(),
                        maxLines = 2,
                    )
                    Text(
                        "Deteksi lewat paket Player List dengan embed DiscordSRV. Pastikan modul Player List aktif.",
                        style = MaterialTheme.typography.bodySmall,
                        color = AzaleaPalette.TextMuted,
                    )
                }
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text("Kirim chat", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                    Switch(checked = sendChat, onCheckedChange = { sendChat = it })
                }
                if (sendChat) {
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        Text("Preview item (show_item embed)", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                        Switch(checked = sendShowItems, onCheckedChange = { sendShowItems = it })
                    }
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        Text("Ikuti blacklist chat", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                        Switch(checked = onlyUnblocked, onCheckedChange = { onlyUnblocked = it })
                    }
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(8.dp),
                        color = AzaleaPalette.CardAlt,
                        border = BorderStroke(1.dp, AzaleaPalette.Border),
                    ) {
                        Column(Modifier.padding(10.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                                Text("Filter", Modifier.weight(1f), style = MaterialTheme.typography.titleSmall)
                                OutlinedButton(
                                    onClick = {
                                        editingFilter = null
                                        showFilterDialog = true
                                    },
                                    contentPadding = PaddingValues(horizontal = 10.dp, vertical = 0.dp),
                                ) { Text("+", fontSize = 16.sp) }
                            }
                            if (filters.isNotEmpty()) {
                                for (f in filters) {
                                    Surface(
                                        modifier = Modifier.fillMaxWidth(),
                                        shape = RoundedCornerShape(6.dp),
                                        color = AzaleaPalette.Card,
                                        border = BorderStroke(1.dp, AzaleaPalette.Border),
                                    ) {
                                        Row(
                                            Modifier.padding(horizontal = 8.dp, vertical = 6.dp),
                                            verticalAlignment = Alignment.CenterVertically,
                                        ) {
                                            Column(Modifier.weight(1f)) {
                                                val badge = if (f.type == "blacklist") "Blacklist" else "Whitelist"
                                                val extra = when {
                                                    f.type == "whitelist" && f.useCustomProfile && f.useGroup -> " · Group"
                                                    f.type == "whitelist" && f.useCustomProfile -> " · Custom"
                                                    else -> ""
                                                }
                                                Text(
                                                    f.name.ifBlank { badge },
                                                    style = MaterialTheme.typography.bodyMedium,
                                                    fontWeight = FontWeight.Medium,
                                                    maxLines = 1,
                                                    overflow = TextOverflow.Ellipsis,
                                                )
                                                Text(
                                                    "$badge$extra · ${f.pattern}",
                                                    style = MaterialTheme.typography.bodySmall,
                                                    color = if (f.type == "blacklist") AzaleaPalette.Danger else AzaleaPalette.Emerald,
                                                    maxLines = 1,
                                                    overflow = TextOverflow.Ellipsis,
                                                )
                                            }
                                            TextButton(
                                                onClick = {
                                                    editingFilter = f
                                                    showFilterDialog = true
                                                },
                                                contentPadding = PaddingValues(horizontal = 6.dp, vertical = 0.dp),
                                            ) { Text("Ubah", fontSize = 11.sp) }
                                            TextButton(
                                                onClick = { filters = filters.filterNot { it.id == f.id } },
                                                contentPadding = PaddingValues(horizontal = 6.dp, vertical = 0.dp),
                                            ) { Text("Hapus", fontSize = 11.sp, color = AzaleaPalette.Danger) }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
        confirmButton = {
            TextButton(
                enabled = urlOk,
                onClick = {
                    onSave(
                        DiscordWebhook(
                            id = initial?.id ?: UUID.randomUUID().toString(),
                            name = whName.trim().ifBlank { "Webhook" },
                            url = url.trim(),
                            enabled = enabled,
                            sendStatus = sendStatus,
                            sendChat = sendChat,
                            sendShowItems = sendShowItems,
                            sendJoinLeave = sendJoinLeave,
                            joinLeaveFilter = joinLeaveFilter.trim(),
                            onlyWhenUnblocked = onlyUnblocked,
                            filters = filters,
                        )
                    )
                },
            ) { Text("Simpan") }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Batal") } },
    )

    if (showFilterDialog) {
        FilterEditorDialog(
            initial = editingFilter,
            onDismiss = { showFilterDialog = false },
            onSave = { saved ->
                val exists = filters.any { it.id == saved.id }
                filters = if (exists) filters.map { if (it.id == saved.id) saved else it } else filters + saved
                showFilterDialog = false
            },
        )
    }
}

@Composable
private fun FilterEditorDialog(
    initial: DiscordFilter?,
    onDismiss: () -> Unit,
    onSave: (DiscordFilter) -> Unit,
) {
    var fName by remember(initial) { mutableStateOf(initial?.name ?: "") }
    var fType by remember(initial) { mutableStateOf(initial?.type ?: "whitelist") }
    var useCustom by remember(initial) { mutableStateOf(initial?.useCustomProfile ?: false) }
    var useGroup by remember(initial) { mutableStateOf(initial?.useGroup ?: false) }
    var customName by remember(initial) { mutableStateOf(initial?.customName ?: "") }
    var customAvatar by remember(initial) { mutableStateOf(initial?.customAvatarUrl ?: "") }
    var pattern by remember(initial) { mutableStateOf(initial?.pattern ?: "") }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(if (initial == null) "Tambah Filter" else "Ubah Filter") },
        text = {
            Column(
                Modifier.fillMaxWidth().verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                OutlinedTextField(
                    value = fName,
                    onValueChange = { fName = it },
                    label = { Text("Nama filter") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Row(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Row(
                        Modifier.clickable { fType = "whitelist" },
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        RadioButton(selected = fType == "whitelist", onClick = { fType = "whitelist" })
                        Text("Whitelist", style = MaterialTheme.typography.bodyMedium)
                    }
                    Row(
                        Modifier.clickable { fType = "blacklist" },
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        RadioButton(selected = fType == "blacklist", onClick = { fType = "blacklist" })
                        Text("Blacklist", style = MaterialTheme.typography.bodyMedium)
                    }
                }
                if (fType == "whitelist") {
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        Text("Gunakan profil custom", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                        Switch(checked = useCustom, onCheckedChange = { useCustom = it })
                    }
                    if (useCustom) {
                        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                            Text("Gunakan group", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                            Switch(checked = useGroup, onCheckedChange = { useGroup = it })
                        }
                        if (useGroup) {
                            Text(
                                "Mode regex 2 group: group(1) jadi nick pengirim (+ cari PP otomatis), group(2) jadi isi pesan.",
                                style = MaterialTheme.typography.bodySmall,
                                color = AzaleaPalette.TextMuted,
                            )
                        } else {
                            OutlinedTextField(
                                value = customName,
                                onValueChange = { customName = it },
                                label = { Text("Nick pengirim") },
                                singleLine = true,
                                modifier = Modifier.fillMaxWidth(),
                            )
                            OutlinedTextField(
                                value = customAvatar,
                                onValueChange = { customAvatar = it.trim() },
                                label = { Text("Link PP (avatar URL)") },
                                singleLine = true,
                                modifier = Modifier.fillMaxWidth(),
                            )
                        }
                    }
                }
                OutlinedTextField(
                    value = pattern,
                    onValueChange = { pattern = it },
                    label = {
                        Text(
                            if (fType == "whitelist" && useCustom && useGroup) "Pattern (regex 2 group)"
                            else "Pattern (teks atau /regex/)"
                        )
                    },
                    placeholder = {
                        Text(
                            if (fType == "whitelist" && useCustom && useGroup) "^\\[\\d+\\]\\s*『[^』]+』\\s*(\\S+)\\s*»\\s*(.*)$"
                            else "caught Rare"
                        )
                    },
                    modifier = Modifier.fillMaxWidth(),
                    maxLines = 3,
                )
            }
        },
        confirmButton = {
            TextButton(
                enabled = pattern.isNotBlank(),
                onClick = {
                    val isWl = fType == "whitelist"
                    onSave(
                        DiscordFilter(
                            id = initial?.id ?: UUID.randomUUID().toString(),
                            name = fName.trim().ifBlank { if (isWl) "Whitelist" else "Blacklist" },
                            type = fType,
                            useCustomProfile = isWl && useCustom,
                            useGroup = isWl && useCustom && useGroup,
                            customName = if (isWl && useCustom && !useGroup) customName.trim() else "",
                            customAvatarUrl = if (isWl && useCustom && !useGroup) customAvatar.trim() else "",
                            pattern = pattern.trim(),
                        )
                    )
                },
            ) { Text("Simpan") }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Batal") } },
    )
}

@Composable
private fun SessionsPage(
    sessions: List<BotSession>,
    nowMs: Long,
    onOpen: (String) -> Unit,
    onGoServers: () -> Unit,
) {
    val activeCount = sessions.count { it.isActive() }
    LazyColumn(
        Modifier.fillMaxSize().padding(horizontal = 12.dp),
        contentPadding = PaddingValues(top = 8.dp, bottom = 32.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        item {
            Row(
                Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    if (sessions.isEmpty()) "Sesi bot aktif akan tampil di sini"
                    else "${sessions.size} sesi · $activeCount aktif",
                    Modifier.weight(1f),
                    style = MaterialTheme.typography.bodyMedium,
                    color = AzaleaPalette.TextMuted,
                )
                if (activeCount > 0) {
                    OutlinedButton(
                        onClick = { Core.disconnectAll() },
                        contentPadding = PaddingValues(horizontal = 10.dp, vertical = 0.dp),
                        border = BorderStroke(1.dp, AzaleaPalette.Border),
                    ) {
                        Text("Putus Semua", color = AzaleaPalette.Danger, fontSize = 12.sp)
                    }
                }
            }
        }
        if (sessions.isEmpty()) {
            item {
                Card(
                    Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(12.dp),
                    colors = CardDefaults.cardColors(containerColor = AzaleaPalette.Card),
                    border = BorderStroke(1.dp, AzaleaPalette.Border),
                ) {
                    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text("Belum ada sesi bot", style = MaterialTheme.typography.titleMedium)
                        Text(
                            "Pilih username di tab Akun lalu tekan Konek di tab Server. Kamu bisa menjalankan beberapa akun sekaligus dengan username berbeda.",
                            style = MaterialTheme.typography.bodySmall,
                            color = AzaleaPalette.TextMuted,
                        )
                        Button(onClick = onGoServers) { Text("Ke tab Server") }
                    }
                }
            }
        } else {
            items(sessions, key = { it.id }) { s ->
                val st by s.status.collectAsState()
                val onlineSince by s.onlineSinceMs.collectAsState()
                val uptime = if (st == "online" && onlineSince != null) " · ${formatDuration(nowMs - onlineSince!!)}" else ""
                val isRunning = st != "offline" || s.isWanted()
                val dotColor = when (st) {
                    "online" -> AzaleaPalette.Emerald
                    "connecting", "reconnecting" -> AzaleaPalette.BorderSelected
                    else -> AzaleaPalette.TextMuted
                }
                Card(
                    modifier = Modifier.fillMaxWidth().clickable { onOpen(s.id) },
                    shape = RoundedCornerShape(12.dp),
                    colors = CardDefaults.cardColors(containerColor = AzaleaPalette.Card),
                    border = BorderStroke(1.dp, if (st == "online") AzaleaPalette.Emerald else AzaleaPalette.Border),
                ) {
                    Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Box(Modifier.size(9.dp).clip(CircleShape).background(dotColor))
                            Spacer(Modifier.width(8.dp))
                            Column(Modifier.weight(1f)) {
                                Text(
                                    s.server.name,
                                    style = MaterialTheme.typography.titleMedium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    "${s.account.username} · ${s.server.host}:${s.server.port}",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = AzaleaPalette.TextMuted,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    statusLabel(st) + uptime,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = if (st == "online") AzaleaPalette.Emerald else AzaleaPalette.TextMuted,
                                )
                            }
                        }
                        Row(
                            Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                        ) {
                            OutlinedButton(
                                onClick = { Core.removeSession(s.id) },
                                contentPadding = PaddingValues(horizontal = 10.dp, vertical = 0.dp),
                                border = BorderStroke(1.dp, AzaleaPalette.Border),
                            ) { Text("Hapus", fontSize = 12.sp, color = AzaleaPalette.TextMuted) }
                            if (isRunning) {
                                OutlinedButton(
                                    onClick = { s.disconnect() },
                                    contentPadding = PaddingValues(horizontal = 10.dp, vertical = 0.dp),
                                    border = BorderStroke(1.dp, AzaleaPalette.Border),
                                ) { Text("Putus", fontSize = 12.sp, color = AzaleaPalette.Danger) }
                            } else {
                                OutlinedButton(
                                    onClick = { s.connect() },
                                    contentPadding = PaddingValues(horizontal = 10.dp, vertical = 0.dp),
                                    border = BorderStroke(1.dp, AzaleaPalette.Emerald),
                                ) { Text("Konek", fontSize = 12.sp, color = AzaleaPalette.Emerald) }
                            }
                            Button(
                                onClick = { onOpen(s.id) },
                                contentPadding = PaddingValues(horizontal = 14.dp, vertical = 0.dp),
                            ) { Text("Buka", fontSize = 12.sp) }
                        }
                    }
                }
            }
        }
    }
}


@Composable
private fun AiRuleEditorDialog(
    initial: AiRule?,
    allRules: List<AiRule>,
    webhooks: List<DiscordWebhook>,
    onDismiss: () -> Unit,
    onSave: (AiRule) -> Unit,
) {
    var rName by remember(initial) { mutableStateOf(initial?.name ?: "") }
    var rEnabled by remember(initial) { mutableStateOf(initial?.enabled ?: true) }
    var rMode by remember(initial) { mutableStateOf(initial?.mode ?: "draft") }
    var rPattern by remember(initial) { mutableStateOf(initial?.pattern ?: "") }
    var rPrefix by remember(initial) { mutableStateOf(initial?.sendPrefix ?: "") }
    var rAliases by remember(initial) { mutableStateOf(initial?.aliases ?: "") }
    var rAllowed by remember(initial) { mutableStateOf(initial?.allowedSenders ?: "") }
    var rIncludePublic by remember(initial) { mutableStateOf(initial?.includePublicContext ?: false) }
    var rCtxIds by remember(initial) { mutableStateOf(initial?.includeContextRuleIds?.toSet() ?: emptySet()) }
    var rWebhookId by remember(initial) { mutableStateOf(initial?.webhookId ?: "") }
    var rPrompt by remember(initial) { mutableStateOf(initial?.promptOverride ?: "") }
    val otherRules = remember(allRules, initial) { allRules.filter { it.id != initial?.id } }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(if (initial == null) "Tambah Aturan AI" else "Ubah Aturan AI") },
        text = {
            Column(
                Modifier.fillMaxWidth().verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                OutlinedTextField(
                    value = rName,
                    onValueChange = { rName = it },
                    label = { Text("Nama aturan (mis. Clan Chat)") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text("Aktif", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                    Switch(checked = rEnabled, onCheckedChange = { rEnabled = it })
                }
                Text("Mode", style = MaterialTheme.typography.labelMedium, color = AzaleaPalette.TextMuted)
                Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
                    Row(Modifier.clickable { rMode = "draft" }, verticalAlignment = Alignment.CenterVertically) {
                        RadioButton(selected = rMode == "draft", onClick = { rMode = "draft" })
                        Text("Draft ke Discord", style = MaterialTheme.typography.bodySmall)
                    }
                    Row(Modifier.clickable { rMode = "auto" }, verticalAlignment = Alignment.CenterVertically) {
                        RadioButton(selected = rMode == "auto", onClick = { rMode = "auto" })
                        Text("Auto-kirim", style = MaterialTheme.typography.bodySmall)
                    }
                }
                OutlinedTextField(
                    value = rPattern,
                    onValueChange = { rPattern = it },
                    label = { Text("Pattern masuk (regex 2 group)") },
                    placeholder = { Text("^\\[[^\\]]+\\]\\s*<([^>]+)>\\s*(?:\\[[^\\]]+\\]\\s*)?:\\s*(.*)$") },
                    modifier = Modifier.fillMaxWidth(),
                    maxLines = 3,
                )
                Text(
                    "group(1) = pengirim, group(2) = isi pesan.",
                    style = MaterialTheme.typography.bodySmall,
                    color = AzaleaPalette.TextMuted,
                )
                OutlinedTextField(
                    value = rPrefix,
                    onValueChange = { rPrefix = it },
                    label = { Text("Prefix command kirim (mis. /.  atau kosong)") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = rAliases,
                    onValueChange = { rAliases = it },
                    label = { Text("Alias mention (pisah koma, opsional)") },
                    placeholder = { Text("bot, asisten") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = rAllowed,
                    onValueChange = { rAllowed = it },
                    label = { Text("Whitelist nick (pisah koma, kosong=semua)") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text("Ikut baca chat umum (konteks)", Modifier.weight(1f), style = MaterialTheme.typography.bodySmall)
                    Switch(checked = rIncludePublic, onCheckedChange = { rIncludePublic = it })
                }
                if (otherRules.isNotEmpty()) {
                    Text("Konteks aturan lain", style = MaterialTheme.typography.labelMedium, color = AzaleaPalette.TextMuted)
                    for (other in otherRules) {
                        val checked = other.id in rCtxIds
                        Row(
                            Modifier.fillMaxWidth().clickable {
                                rCtxIds = if (checked) rCtxIds - other.id else rCtxIds + other.id
                            },
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Checkbox(
                                checked = checked,
                                onCheckedChange = { c ->
                                    rCtxIds = if (c) rCtxIds + other.id else rCtxIds - other.id
                                },
                            )
                            Text(other.name.ifBlank { "Aturan AI" }, style = MaterialTheme.typography.bodySmall)
                        }
                    }
                }
                Text("Webhook draf / log AI", style = MaterialTheme.typography.labelMedium, color = AzaleaPalette.TextMuted)
                Row(
                    Modifier.fillMaxWidth().clickable { rWebhookId = "" },
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    RadioButton(selected = rWebhookId.isBlank(), onClick = { rWebhookId = "" })
                    Text("Tidak ada (log app saja)", style = MaterialTheme.typography.bodySmall)
                }
                for (wh in webhooks) {
                    Row(
                        Modifier.fillMaxWidth().clickable { rWebhookId = wh.id },
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        RadioButton(selected = rWebhookId == wh.id, onClick = { rWebhookId = wh.id })
                        Text(wh.name.ifBlank { "Webhook" }, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
                OutlinedTextField(
                    value = rPrompt,
                    onValueChange = { rPrompt = it },
                    label = { Text("Override persona (opsional)") },
                    maxLines = 3,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        },
        confirmButton = {
            TextButton(
                enabled = rPattern.isNotBlank(),
                onClick = {
                    onSave(
                        AiRule(
                            id = initial?.id ?: UUID.randomUUID().toString(),
                            name = rName.trim().ifBlank { "AI Chat" },
                            enabled = rEnabled,
                            mode = rMode,
                            pattern = rPattern.trim(),
                            sendPrefix = rPrefix,
                            aliases = rAliases.trim(),
                            allowedSenders = rAllowed.trim(),
                            includeContextRuleIds = rCtxIds.toList(),
                            includePublicContext = rIncludePublic,
                            webhookId = rWebhookId,
                            promptOverride = rPrompt.trim(),
                        )
                    )
                },
            ) { Text("Simpan") }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Batal") } },
    )
}
