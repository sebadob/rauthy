import type { I18nAdmin } from './interface.ts';

export let I18nAdminZh: I18nAdmin = {
    api_key: {
        delete1: '您确定要删除此API密钥吗？',
        expires: '过期时间',
        generate1: '您可以在此处为此API密钥生成新的密钥。',
        generate2: `生成后您只会看到一次该密钥。
            当生成新密钥时，旧密钥将被永久覆盖。
            此操作无法撤销！`,
        generate3: `API密钥必须在HTTP <code>Authorization</code>
            请求头中按以下格式提供：`,
        generate4: '您可以使用以下<code>curl</code>请求来测试您的新密钥：',
        generate5: '如果您没有安装<code>jq</code>且上述命令失败：',
        keyName: '密钥名称',
        limitedValidity: '有限有效期',
    },
    attrs: {
        delete1: '您确定要删除此属性吗？',
        defaultValue: '默认值',
        desc: '描述',
        makeEditable: '设为可编辑',
        makeEditableP1: '您可以转换此属性并允许用户自己进行编辑。',
        makeEditableP2: `<b>注意：</b>此操作无法撤消！所有来自用户的直接输入都是不受信任的数据，
            绝不能用于任何形式的身份验证或授权！`,
        makeEditableP3: `由于过去可能已接受不受信任的输入，
            属性无法从可编辑状态更改为不可编辑状态，无论这种情况持续多长时间。`,
        name: '属性名称',
        userEditable: '用户可编辑',
    },
    backup: {
        createBackup: '创建备份',
        disabledDesc: '此功能仅在配置Hiqlite作为数据库时存在。',
        lastModified: '最后修改',
        local: '本地',
        name: '名称',
        size: '大小',
    },
    clients: {
        settings: { general: '常规', tokens: '令牌', integrations: '集成' },
        allowedResources: '允许的资源',
        defaultAud: '默认受众 (aud)',
        actorSameClient: 'Actor token from this client only',
        descAllowedResources: `此客户端可以请求的可选 RFC 8707 资源指示符。空列表将以 'invalid_target' 拒绝任何 'resource' 请求参数。`,
        descDefaultAud: `无论是否提供 'resource' 请求参数，始终添加到此客户端令牌中的受众 (aud)。`,
        descActorSameClient: `When enabled, an 'actor_token' in a token exchange must have been issued to this client; any other is rejected.`,
        backchannelLogout: '如果此客户端支持{{ OIDC_BCL }}，您可以在此处提供URI。',
        branding: {
            title: '外观',
            theme: '主题',
            light: '浅色主题',
            dark: '深色主题',
            preview: '预览',
            assets: '徽标和网站图标',
            logo: '徽标',
            advanced: '高级 CSS',
            resetTheme: '重置主题',
            resetThemeConfirm: '恢复默认颜色和圆角半径？',
            assetsImmediate: '文件更改会立即生效。',
            descHsl: `以下值必须以HSL值形式给出。您只需提供基本颜色。
            透明度通道和其他值由主题动态调整。`,
            descFullCss: `以下值必须是完全有效的CSS <code>color</code>值。
                您也可以使用复杂计算或上面定义的CSS变量。`,
            descVariables: `每个标签同时也是CSS变量名。这意味着，
                您可以在自由输入框中引用它们，例如<code>hsla(var(--action) / .7)</code>。`,
            faviconPreviewAlt: '客户端网站图标预览',
            faviconUpload: '上传网站图标',
        },
        claimsAtRoot: 'Emit claims at the token root',
        claimsAtRootWarning: `This client's claims are written at the token root
            instead of being nested under 'custom'. You own collision-correctness: if a claim
            name collides with a reserved JWT claim, token issuance fails. Root-level custom
            claims may also break with future protocol or feature changes. Reference:`,
        claims: 'Custom claims (client_credentials)',
        claimsDesc: `A JSON object emitted into client_credentials tokens, nested under the
            custom claim. Max 1024 serialized characters.`,
        confidential: '机密',
        confidentialNoSecret: '这是一个非机密客户端，因此没有密钥。',
        config: '客户端配置',
        consent: {
            builtIn: '内置',
            desc: `设置 'consent.enable' 时同意页面内容的来源。内置显示请求的 scopes。URL 必须以 JSON 形式提供同意内容。针对所请求资源的 '[[consent.sources]]' 条目优先。`,
            source: '同意来源',
        },
        delete1: '您确定要删除此客户端吗？',
        descAuthCode: `可以调整认证码的有效性以提高安全性。认证码
            只能使用一次，默认有效时间为60秒。只要客户端能够足够快地执行登录过程，
            有效性越短越好。`,
        descClientUri: `关于此客户端的URI信息和联系方式将显示在
            登录页面上。`,
        descName: `客户端名称可以更改而不会影响客户端配置。
            它只会在登录页面上显示。`,
        descGroupPrefix: `登录到此客户端可能会受到可选组前缀的限制。
            只有分配给匹配组的用户才被允许登录。`,
        descOrigin: `外部额外允许的来源 - 通常只有当此客户端
            需要直接从浏览器向Rauthy发出请求时才需要，典型的是SPA。`,
        descPKCE: `如果客户端支持，您应该始终激活S256 PKCE以获得额外的安全性。
            如果使用非机密客户端（例如SPA），则至少必须激活其中一个PKCE挑战以确保足够的安全性。`,
        descPKCEEnforce: `如果激活了任何PKCE，Rauthy将在登录期间强制使用，
            并拒绝不包含有效挑战的登录请求。`,
        descUri: `您可以提供任意数量的重定向URI。在每个URI末尾，
            您可以使用<code>*</code>作为通配符。`,
        errConfidentialPKCE: `客户端必须是机密客户端或至少激活一个PKCE
            挑战。`,
        forceMfa: '强制MFA',
        groupLoginPrefix: '登录组前缀',
        name: '客户端名称',
        passwordFlowMfaWarn: `CAUTION: 'Force MFA' and the 'password' flow are enabled at the same 
            time. Rauthy can NOT enforce MFA via this authentication flow because it would violate 
            the OIDC RFC. This means if you strictly require MFA, you need to validate it on the 
            client side. You can use the 'amr' claim to do this.`,
        scim: {
            baseUri: `SCIM基础URI是从中可以正确派生子路由的URI，
                如<code>{base_uri}/Users/{id}</code>。`,
            desc: '如果此客户端支持{{ SCIM_LINK }}，您可以在此处激活它。',
            enable: '启用SCIMv2',
            groupSync: '同步组',
            groupSyncPrefix: '组过滤器前缀',
            groupSyncPrefixDesc: `您可以通过可选前缀过滤同步的组。
                例如，如果存在<code>app:admins</code>和<code>app:users</code>组，
                前缀<code>app:</code>将只同步这些组，以及至少链接到这些组之一的用户。`,
            reqDesc: '兼容性需要满足几项要求：',
            reqLi1: '客户端必须正确处理<code>externalId</code>。',
            reqLi2: `必须支持至少<code>/Users</code>端点的<code>filter=externalId eq "*"</code>和
                <code>filter=userName eq "*"</code>。`,
            reqLi3: `如果应同步组，则<code>/Groups</code>还必须支持
                <code>filter=displayName eq "*"</code>。`,
        },
        scopes: {
            allowed: '允许的作用域',
            default: '默认作用域',
            desc: `允许的作用域是客户端在使用<code>authorization_code</code>流程
            重定向到登录时动态请求的作用域。默认作用域将始终添加到令牌中，
            以解决使用<code>password</code>等流程时的一些问题。`,
        },
        secret: {
            doCache: '缓存客户端密钥',
            cacheDuration: '缓存时长（小时）',
            generate: '生成新密钥',
            rotateDesc1: `为了实现平滑更新和密钥轮换，您可以选择在内存中缓存当前密钥一段时间。
                您可以输入1到24小时之间的值。`,
            rotateDesc2: '注意：如果发生泄露，您不应缓存当前密钥！',
        },
        tokenLifetime: {
            p1: `令牌生命周期适用于访问令牌和ID令牌，以秒为单位。`,
            p2: `如果客户端支持EdDSA / Ed25519算法，这应该是首选。
                RSA算法仅出于兼容性考虑而存在。ML-DSA需要能够验证这些签名的客户端。`,
            p3: `刷新令牌的算法无法更改，因为这些令牌仅供Rauthy使用。`,
            refreshStormWarning: `令牌生命周期低于 150 秒时，刷新令牌会在其签发之时，或之前，生效。
                按固定时间余量刷新的客户端将持续不断地刷新。`,
        },
    },
    common: {
        about: '关于',
        date: '日期',
        time: '时间',
        preferences: '偏好设置',
        profile: '个人资料',
        contactDetails: '联系信息',
        access: '访问权限',
        activity: '活动',

        compactNavigation: '紧凑导航',
        administration: '管理',
        selectEntry: '选择条目',
        selectEntryHint: '从列表中选择一个条目以查看和管理其详细信息。',

        account: '账户',
        addNew: '新增',
        back: '返回',
        caution: '注意',
        contact: '联系人',
        copiedToClip: '值已复制到剪贴板',
        details: '详情',
        edit: '编辑',
        discard: '放弃',
        enabled: '已启用',
        filter: '筛选',
        from: '从',
        information: '信息',
        language: '语言',
        loading: '加载中',
        jsonMeta: 'Metadata as JSON value',
        name: '名称',
        nameExistsAlready: '名称已存在',
        note: '备注',
        noEntries: '无条目',
        preview: '预览',
        reset: '重置',
        unsavedChanges: '未保存的更改',
        unsavedChangesDesc: '您有未保存的更改。要继续并放弃它们吗？',
        searchOptions: '搜索选项',
        until: '直到',
    },
    docs: {
        book: '有关Rauthy本身的通用文档，请查看',
        encryption: '加密',
        encKeys: {
            header: '加密密钥',
            keyActive: '活动密钥',
            keysAvailable: '可用密钥',
            migrate: '迁移',
            migrateToKey: '将所有现有加密值迁移到以下密钥',
            p1: `这些密钥用于独立于底层使用的任何数据存储技术的额外静态加密。
            它们是静态配置的，但可以在此页面手动轮换和迁移。`,
            p2: `活动密钥在Rauthy配置文件/环境变量中静态设置。无法在此处动态更改。
            所有新的JWK加密都将始终使用当前活动密钥。`,
            p3: `如果您迁移所有现有密钥，对于大数据集可能需要几秒钟才能完成。`,
            pNotPossible: '要能够迁移，至少需要2个加密密钥。',
        },
        hashing: {
            calculate: '计算',

            currValuesHead: '当前值',
            currValues1: '来自后端的当前值如下：',
            currValuesNote: `注意：后端的登录时间仅在Rauthy启动后至少成功登录5次后才能提供良好指导。
            刚重启后的基准值始终为2000毫秒，并会随着时间推移和每次成功登录进行调整。`,
            currValuesThreadsAccess: 'Rauthy可访问的线程数(p_cost)',

            loginTimeHead: '关于登录时间',
            loginTime1: `一般来说，用户希望一切尽可能快速。但在安全登录时，
            500-1000毫秒之间的时间应该不是问题。登录时间不能太短，因为它显然会降低哈希强度。`,
            loginTime2: `为了默认提供尽可能多的安全性，此工具不允许您将登录时间设置低于500毫秒。`,

            mCost1: `<code>m_cost</code>定义了哈希使用的<b>内存（以kB为单位）</b>。
            值越高越好，当然。但您需要记住服务器资源。<br>
            例如，当同时哈希4个密码时，后端在哈希过程中需要<code>4 x m_cost</code>。
            这些资源必须可用。`,
            mCost2: `调整<code>m_cost</code>相当简单。定义Rauthy应使用的最大内存量，
            除以允许的最大并行登录数(<code>MAX_HASH_THREADS</code>)，然后减去少量静态内存量。
            应考虑多少静态内存取决于所使用的数据库和用户总数，但通常在32-96MB范围内。`,
            mCost3: '允许的最小<code>m_cost</code>为<code>32768</code>。',

            pCost1: `<code>p_cost</code>定义了哈希的<b>并行度</b>。这个值通常最多达到约8，
            这也是Rauthy的默认值。`,
            pCost2: `一般规则是：<br>
            将<code>p_cost</code>设置为可用核心数的两倍。<br>
            例如，如果您有4个核心可用，则将<code>p_cost</code>设置为<code>8</code>。<br>
            然而，此值必须考虑配置的允许并行登录数(<code>MAX_HASH_THREADS</code>)
            并相应减少。`,

            tCost1: `<code>t_cost</code>定义了哈希所需的<b>时间</b>。实际上，
            这是唯一需要调整的值，因为<code>m_cost</code>和<code>p_cost</code>
            基本上是由环境决定的。`,
            tCost2: `调整很简单：相应设置<code>m_cost</code>和<code>p_cost</code>，
            然后增加<code>t_cost</code>直到达到您的哈希时间目标。`,

            utilityHead: '参数计算工具',
            utility1: `您可以使用此工具为您的部署近似最佳值。请记住，
            这应该在Rauthy最终位置执行，并具有所有最终可用资源。您应在负载下执行此工具以避免过度调整。`,
            utility2: `<code>m_cost</code>是可选的，如果为空则会选择安全的最小值<code>32768</code>。
            <code>p_cost</code>也是可选的，如果为空Rauthy将利用其能看到的所有线程。`,

            time: '时间',
            targetTime: '目标时间',
            tune: '重要：这些值需要在最终架构上进行调整！',
            pDetails: `如果您想要详细了解Argon2ID，在线有很多资源。本指南仅简要介绍这些值。
            需要配置三个值：`,
            pTune: `它们根据系统能力而变化。系统越强大，这些值就越安全。`,
            pUtility: `此工具帮助您找到适合平台的最佳Argon2ID设置。
            Argon2ID目前是最安全的密码哈希算法。要充分发挥其潜力，
            必须针对每个部署进行调整。`,
        },
        openapi: '如果您想集成外部应用程序并使用Rauthy的API，请查看',
        openapiNote: '在默认配置中，Swagger UI不会通过上面的链接激活。',
        openapiEnable:
            '它 可以通过配置"server.swagger_ui_enable"和可能的"server.swagger_ui_public"激活。',
        source: '源代码可以在这里找到',
    },
    editor: {
        bold: '粗体',
        code: '代码',
        heading1: '标题1',
        heading2: '标题2',
        heading3: '标题3',
        italic: '斜体',
        link: '链接',
        listBullet: '列表',
        listTasks: '任务',
        listNumbered: '编号列表',
        paragraph: '段落',
        quote: '引用',
        removeFmt: '清除格式',
        strikeThrough: '删除线',
        textArea: '编辑文本',
    },
    email: {
        cancelJob: '取消任务',
        filterType: ['无', '在组中', '不在组中', '拥有角色', '没有角色'],
        immediate: '立即',
        jobs: '电子邮件任务',
        scheduled: '预定发送',
        sendAllUsers: '此邮件将发送给所有用户。',
        sendAllUsersFiltered: '此邮件将发送给按以下条件筛选的用户：',
        sendMail: '发送邮件',
        subject: '主题',
        userFilter: '用户筛选',
    },
    error: {
        needsAdminRole: `您未分配到<b>rauthy_admin</b>角色。<br/>
            您无权访问管理面板。`,
        noAdmin: `Rauthy管理员账户必须<b>启用MFA。</b><br>
            请导航到您的<b>账户</b>并激活MFA。<br>
            之后，您需要注销并重新登录。`,
    },
    events: {
        searchContent: '内容',
        timestamp: '时间戳',
        level: '级别',
        type: '类型',
        allLevels: '所有级别',
        sendTest: '发送测试事件',
        eventLevel: '事件级别',
        eventType: '事件类型',
    },
    groups: {
        delete1: '您确定要删除此组吗？',
        name: '组名',
        users: {
            empty: 'This group has no assigned users.',
            remove: 'Remove from this group',
        },
    },
    jwks: {
        alg: '算法',
        p1: '这些是用于令牌签名的Json Web密钥(JWK)。',
        p2: `JWK默认每月1日轮换。对于所有新创建的令牌，
        只会使用给定算法的最新可用密钥进行签名。旧密钥将保留一段时间以确保
        当前有效的令牌仍能正确验证。一段时间后，它们将自动清理。`,
        p3: `密钥也可以手动轮换。根据运行此Rauthy实例的硬件，
        可能需要几秒钟。`,
        type: '类型',
        rotateKeys: '轮换密钥',
    },
    kv: {
        limit: '上限',
        accessTestDesc: `The access key must be provided in the <code>Authorization</code> header as 
            <code>Bearer</code> token. The following <code>curl</code> command can be used for
            testing.`,
        addNewKey: 'New Access Key',
        addNewNs: 'New Namespace',
        addNewValue: 'New Value',
        delConfirm: 'Do you really want to delete this Access Key?',
        delNsMsg: 'Do you really want to delete this namespace including all existing data?',
        encryptedDesc: `For performance reasons, the additional encryption should only be used for 
            particularly sensitive values such as access keys or personal information.`,
        deleteConfirmMsg: `Do you really want to delete the key '{{ key }}'?`,
        help: {
            help: 'Help',
            ops: [
                'Test an Access Key',
                'Get all existing Keys',
                'Get all existing Keys + Values',
                'Set a Key + Value',
                'Get the Value for a Key',
                'Delete a Key',
            ],
            p1: `The external access to KV stores is kept very simple on purpose. There are only a
                few operations:`,
            p2: `Each of these operations requires an Access Key as <code>Bearer</code> token
                (<code>{id}\${secret}</code>) in the <code>Authorization</code> header. An Access 
                Key is only valid for the very namespace it exists in.`,
            p3: `Here you will see examples for the above-mentioned operations using 
                <code>curl</code>.`,
        },
        key: 'Key',
        loadAllValues: 'Load all values',
        storeEncrypted: 'Store value encrypted',
        tabs: ['Data', 'Access', 'Edit', 'Delete'],
        testCmd: 'Test Command',
        value: 'JSON Value',
    },
    nav: {
        kvStore: 'KV 存储',
        apiKeys: 'API密钥',
        attributes: '属性',
        blacklist: '黑名单',
        clients: '客户端',
        config: '配置',
        docs: '文档',
        events: '事件',
        groups: '组',
        providers: '提供商',
        roles: '角色',
        scopes: '作用域',
        sessions: '会话',
        users: '用户',
    },
    options: {
        expires: '过期',
        lastSeen: '最后查看',
        state: '状态',
    },
    pam: {
        addGroup: '新建PAM组',
        addHost: '新建PAM主机',
        addUser: '新建PAM用户',
        deleteHost: '您真的要删除此主机吗？',
        deleteUser: 'Do you really want to delete this user?',
        groupDescGeneric: `通用组是通常在/etc/group中找到的条目的对应物。
            用户可以分配到这些组，并通过NSS查找返回给系统。`,
        groupDescHost: `主机组用于对主机进行分组。对组内主机的NSS查找会返回组内的所有其他主机作为结果。
            用户可以通过将他们分配到主机组来访问主机。`,
        groupDescLocal: `本地组的行为几乎与通用组相同，不同之处在于它们在Rauthy数据库中有ID，
            但NSS代理在相应主机上会将其转换为/etc/group中的ID。
            这样，Rauthy用户就可以分配到已经存在的本地组。`,
        groupDescUser: `用户组由系统自动管理并与同用户名的用户紧密耦合。`,
        groupDescWheel: `此组是特殊的。它是不可变的，并根据用户的组配置动态分配给用户。`,
        groupName: '组名',
        groups: '组',
        groupType: '组类型',
        hostAliases: '主机别名',
        hostLocalPwdOnly: '本地密码登录',
        hostLocalPwdOnlyInfo: `当设置本地密码登录时，它会覆盖本地登录的强制MFA。
            同时，在登录期间（本地）永远不会请求通行密钥，即使用户受MFA保护。
            此选项应仅在确实必要时设置，例如当受MFA保护的用户需要进行本地登录
            而不使用硬件通行密钥时。`,
        ipAddresses: 'IP地址',
        member: '成员',
        nameExistsAlready: '名称已被占用',
        notes: '备注',
        secretShow: '显示密钥',
        secretRotate: '轮换密钥',
        userEmail: '关联用户邮箱',
        username: '用户名',
        usernameNewDesc: `应谨慎选择用户名。出于安全原因，创建后很难轻易更改。`,
    },
    passwordPolicy: {
        configDesc: '新密码策略。',
        resetSet0: '值0表示停用要求。',
        validForDays: '有效天数',
        validityNew: '新密码的有效性。',
    },
    providers: {
        config: {
            allowInsecureTls: '允许不安全的TLS',
            autoLink: '自动链接用户',
            autoLinkDesc1: `如果激活自动链接用户，通过此提供商登录将自动将可能存在的
                未链接用户与此提供商链接。`,
            autoLinkDesc2: `注意：如果提供商不对用户完全验证邮箱地址，
                从而使用户可能添加外来地址，则此选项非常危险并可能导致帐户接管！
                在这种情况下绝不能使用！`,
            hideLogin: '隐藏登录按钮',
            hideLoginDesc: `此提供商的登录按钮在登录页和注册页上被隐藏。仍然可以通过查询参数 "idp_hint"
                进行登录，并可为它添加专用的登录按钮。`,
            clientName: '客户端名称',
            custRootCa: '自定义根CA PEM',
            descAuthMethod: `在<code>/token</code>端点使用的身份验证方法。<br>
                大多数提供商应能与<code>basic</code>配合工作，有些只能使用<code>post</code>。
                在极少数情况下，您需要两者，但这可能导致与其他提供商出现错误。`,
            descClientId: '提供商提供的客户端ID。',
            descClientName: '应在Rauthy登录页面显示的客户端名称。',
            descClientSecret: `提供商提供的客户端密钥。
                至少需要客户端密钥或PKCE。`,
            descScope: `客户端在重定向到登录时应使用的作用域。
                提供以空格分隔的值。`,
            errNoAuthMethod: '您提供了客户端密钥，但没有激活客户端身份验证方法',
            errConfidential: '必须至少是机密客户端或使用PKCE',
            jsonPath: {
                p1: '成功上游登录后，ID令牌中的值可以自动映射。',
                p2: `<code>路径</code>需要以类似正则表达式的语法给出。它可以解析为
                    单个JSON值或解析为JSON对象或数组中的值。`,
                p3: '<code>$.</code>标记JSON对象的开始',
                p4: '<code>*</code>可在路径中用作通配符',
                p5: '<code>$.roles</code>将定位<code>&#123;"roles": "value"&#125;</code>',
                p6: `<code>$.roles.*</code>可以定位对象或数组中的值，如<br>
                    <code>&#123;"roles": ["value", "notMyValue"]&#125;</code>`,
                p7: '<code>value</code> 为精确匹配，除非以 <code>^</code>（前缀）、<code>~</code>（正则）或 <code>^^</code>（字面 <code>^</code>）开头',
                p8: "包含 <code>a-z A-Z 0-9 _ -</code> 之外字符的键需要引号：<code>$..['x-groups']</code>",
            },
            mapRoleGroups:
                '将上游提供方 ID 令牌中的值映射到已存在的本地角色与组。当 <code>path</code> 处的声明匹配 <code>value</code> 时，规则添加其目标；当其所有规则都不匹配时移除目标。只有此处配置的目标会被移除，而此处配置的目标属于该提供方：管理员手动授予该用户的角色与组，在没有任何规则匹配的登录中同样会被移除。',
            addMapping: '添加映射',
            removeMapping: '移除映射',
            mappingTyp: '类型',
            typRole: '角色',
            typGroup: '组',
            pathClaim: '声明路径',
            valueClaim: '声明值',
            targetClaim: '角色 / 组',
            noTargetSelected: '— 无角色 / 组 —',
            targetMissing:
                '保存的目标 {{ target }} 不再是角色或组。请选择一个现有的目标，或移除此映射。',
            groupAdminTarget: '(组管理员)',
            maxMappings: '一个认证提供方最多支持 32 条声明映射。',
            regexCost:
                '以 <code>~</code> 开头的 <code>value</code> 是正则表达式，会在每次登录时对每个声明节点求值：请加上锚点并尽量保持简单。',
            lookup: '查找',
            pathAdminClaim: '管理员声明路径',
            pathMfaClaim: 'MFA声明路径',
            rootPemCert: '根PEM证书',
            mapMfa: `如果您的提供商在登录期间发出表明用户至少使用了2FA的声明，
                您可以指定MFA声明路径。`,
            mapUser: `您可以根据上游ID声明将用户映射为Rauthy管理员。`,
            valueAdminClaim: '管理员声明值',
            valueMfaClaim: 'MFA声明值',
        },
        delete: {
            areYouSure: '您确定要删除此提供商吗？',
            forceDelete: '强制删除',
            isInUse1: '此提供商正在被活跃用户使用！',
            isInUse2: `您可以强制删除它，但没有本地密码或通行密钥的用户
                将无法再登录。`,
            linkedUsers: '链接用户',
        },
    },
    roles: {
        adminNoMod: '<code>rauthy_admin</code>角色是不可变的。',
        delete1: '您确定要删除此角色吗？',
        name: '角色名称',
        users: {
            empty: 'This role has no assigned users.',
            remove: 'Remove from this role',
        },
    },
    scopes: {
        claimsAtRoot: 'Emit claims at token root',
        claimsAtRootWarning: `This scope's mapped attributes are written at the token root
            instead of being nested under 'custom'. You own collision-correctness: if a mapped
            attribute name collides with a reserved JWT claim, token issuance fails. Root-level custom
            claims may also break with future protocol or feature changes. Reference:`,
        defaultNoMod: '这是默认OIDC作用域。这些是不可变的。',
        delete1: '您确定要删除此作用域吗？',
        deleteDefault: '默认OIDC作用域无法删除。',
        mapping1: '您可以将自定义作用域映射到属性。',
        mapping2: `所有已配置的附加属性都可以为每个用户提供自定义值。
            当它们映射到作用域时，可以包含在访问令牌和/或ID令牌中。`,
        name: '作用域名称',
    },
    search: {
        orderBy: '排序方式...',
        orderChangeToAsc: '更改为升序',
        orderChangeToDesc: '更改为降序',
    },
    sessions: {
        invalidateAll: '使所有会话无效',
    },
    tabs: {
        config: '配置',
        delete: '删除',
    },
    tos: {
        accepted: '已接受',
        addNewToS: '添加新服务条款',
        addNewToSFromCurrent: 'New ToS from selected',
        added: '已添加',
        checkStatus: '检查用户状态',
        immutable: `注意：添加新服务条款后，它们是不可变的且无法删除！`,
        noneExist: '尚未添加任何服务条款。',
        optUntil: {
            desc: `在过渡期内，接受更新的服务条款是可选的。此后才变为强制性。`,
            enable: '启用过渡时间',
            label: '过渡时间结束',
        },
        tos: '服务条款',
    },
    users: {
        searchName: '名字',
        searchUsername: '用户名',
        antiLockout: {
            rule: '防锁定规则',
            delete: '无法删除',
            disable: '无法禁用',
            rauthyAdmin: '无法移除rauthy_admin规则',
        },
        attributes: '属性',
        consents: {
            title: '同意',
            desc: '此用户向应用授予的同意。时间以您的本地时区显示；将鼠标悬停在时间上可查看 UTC 时间。',
            none: '此用户尚未向任何应用授予同意。',
            revokeDesc:
                '撤销将删除该同意，应用将无法再续期其对此用户的访问权限。应用需要重新请求用户的同意。',
            revokeAllDesc: '撤销此用户的所有同意。每个应用都需要重新请求用户的同意。',
            sessionsWarning: '该用户的所有会话也会被删除，用户将在所有地方退出登录。',
        },
        deleteUser: '您确定要删除此用户吗？',
        descAttr: `设置自定义用户属性。所有键/值对将作为字符串/JSON值处理。`,
        forceLogout: `您确定要使此用户的所有现有会话无效并删除所有刷新令牌吗？`,
        groupAdmin: {
            notManagedTitle: '不在您群组中的用户',
            notManagedDesc: `该用户不属于任何您管理的群组，因此其详细信息处于隐藏状态。
                将该用户添加到您的一个或多个群组即可进行管理。
                您管理范围之外的成员关系将被保留。`,
            addToGroups: '添加到我的群组',
        },
        lastLogin: '最后登录',
        manualInitDesc: `也可以在此处初始化用户。在这种情况下，您需要直接传达密码。`,
        manualInit: '手动初始化',
        mfa: {
            otp: {
                title: 'One Time Password',
                mfaDelete1: 'You can delete OTPs for this users.',
                mfaDelete2: `Caution! The deletion of an OTP <b>cannot be reverted</b> without the user
                    doing a fully new registration.`,
                noMfaOtps: 'This user has no registered OTPs.',
            },
            webauthn: {
                title: 'Passkeys',
                mfaDelete1: '您可以删除此用户的通行密钥。',
                mfaDelete2: `注意！通行密钥的删除<b>无法撤销</b>，除非用户
            进行全新的注册。`,
                noMfaKeys: '此用户没有注册的通行密钥。',
            },
        },
        pkOnly1: '这是一个仅通行密钥账户。',
        pkOnly2: '这意味着该用户使用无密码登录，根本没有设置密码。',
        pkOnly3: `如果此用户丢失了所有通行密钥，可以完全重置账户并发送新的密码重置邮件。
            为此，请导航到'MFA'选项卡并删除所有现有的通行密钥。`,
        pwdNoInit: '用户尚未执行初始密码重置。',
        pwdSendEmailBtn: '发送重置邮件',
        pwdSendEmailDesc: '如果用户未收到邮件，您可以发送新的重置邮件。',
        savePassword: '保存密码',
        selfServiceDesc: '您可以设置新密码或发送重置邮件。',
        sendResetEmail: '发送重置邮件',
    },
    validation: {
        css: '无效的CSS值',
        origin: '无效的来源',
        uri: '无效的URI',
        redirectUri: {
            comma: '重定向 URI 不能包含逗号 (,)',
            controlChar: '重定向 URI 的查询参数名称中不能包含控制字符',
            fragment: '重定向 URI 不能包含片段 (#)',
            reservedKey: '重定向 URI 不能包含查询参数 "{{ KEY }}"，因为它由授权响应设置',
            reservedKeyLogout: '登出后重定向 URI 不能包含查询参数 "{{ KEY }}"，因为它在登出时设置',
        },
    },
};
