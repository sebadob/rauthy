use rauthy_common::language::Language;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct I18nEmailChangeInfoNew<'a> {
    pub subject: &'a str,
    pub header: &'a str,
    pub click_link: &'a str,
    pub validity: &'a str,
    pub expires: &'a str,
    pub button_text: &'a str,
}

impl I18nEmailChangeInfoNew<'_> {
    #[must_use]
    pub fn build(lang: &Language) -> Self {
        match lang {
            Language::Cs => Self::build_cs(),
            Language::De => Self::build_de(),
            Language::En => Self::build_en(),
            Language::Es => Self::build_es(),
            Language::Fr => Self::build_fr(),
            Language::It => Self::build_it(),
            Language::Ja => Self::build_ja(),
            Language::Ko => Self::build_ko(),
            Language::Nb => Self::build_nb(),
            Language::Nl => Self::build_nl(),
            Language::Pl => Self::build_pl(),
            Language::Pt => Self::build_pt(),
            Language::Ru => Self::build_ru(),
            Language::Uk => Self::build_uk(),
            Language::ZhHans => Self::build_zh_hans(),
        }
    }
}

impl I18nEmailChangeInfoNew<'_> {
    fn build_cs() -> Self {
        Self {
            subject: "Žádost o změnu e-mailu",
            header: "Žádost o změnu e-mailu –",
            click_link: "Kliknutím na odkaz níže potvrdíte svou e-mailovou adresu.",
            validity: "Z bezpečnostních důvodů platí odkaz jen krátkou dobu.",
            expires: "Odkaz platí do:",
            button_text: "Potvrdit e-mail",
        }
    }

    fn build_de() -> Self {
        Self {
            subject: "E-Mail Wechsel Anfrage",
            header: "E-Mail Wechsel angefordert für",
            click_link: "Zum Bestätigen der E-Mail Adresse den unten stehenden Link nutzen.",
            validity: "Dieser Link ist aus Sicherheitsgründen nur für kurze Zeit gültig.",
            expires: "Link gültig bis:",
            button_text: "E-Mail Bestätigen",
        }
    }

    fn build_en() -> Self {
        Self {
            subject: "E-Mail Change Request",
            header: "E-Mail change request for",
            click_link: "Click the link below to confirm your E-Mail address.",
            validity: "This link is only valid for a short period of time for security reasons.",
            expires: "Link expires:",
            button_text: "Confirm E-Mail",
        }
    }

    fn build_es() -> Self {
        Self {
            subject: "Solicitud de cambio de correo electrónico",
            header: "Solicitud de cambio de correo electrónico para",
            click_link: "Haga clic en el enlace de abajo para confirmar su dirección de correo electrónico.",
            validity: "Por motivos de seguridad, este enlace solo es válido durante un breve período de tiempo.",
            expires: "El enlace caduca el:",
            button_text: "Confirmar correo electrónico",
        }
    }

    fn build_fr() -> Self {
        Self {
            subject: "Demande de modification de l'e-mail",
            header: "Demande de modification par e-mail pour",
            click_link: "Cliquez sur le lien ci-dessous pour confirmer votre adresse e-mail.",
            validity: "Ce lien n'est valable que pendant une courte période pour des raisons de sécurité.",
            expires: "Le lien expire :",
            button_text: "Confirmer l'e-mail",
        }
    }

    fn build_it() -> Self {
        Self {
            subject: "Richiesta di cambio indirizzo email",
            header: "Richiesta di cambio indirizzo email per",
            click_link: "Apri il link qui sotto per confermare il tuo indirizzo email.",
            validity: "Per motivi di sicurezza, il link è valido solo per un breve periodo.",
            expires: "Il link scade il:",
            button_text: "Conferma indirizzo email",
        }
    }

    fn build_ja() -> Self {
        Self {
            subject: "メールアドレス変更のご依頼",
            header: "メールアドレス変更のご依頼 -",
            click_link: "下のリンクをクリックして、メールアドレスを確認してください。",
            validity: "このリンクは、安全のため短い時間だけ有効です。",
            expires: "リンクの有効期限:",
            button_text: "メールアドレスを確認する",
        }
    }

    fn build_ko() -> Self {
        Self {
            subject: "이메일 변경 요청",
            header: "이메일 변경 요청:",
            click_link: "이메일 주소를 승인하려면 아래에 있는 링크를 클릭해 주세요.",
            validity: "이 링크는 보안상의 이유로 짧은 시간 동안에만 유효합니다.",
            expires: "링크 만료일:",
            button_text: "이메일 승인",
        }
    }

    fn build_nb() -> Self {
        Self {
            subject: "Epostbytte etterspørsel",
            header: "Epostbytte etterspurt for",
            click_link: "Klikk på lenken under for å bekrefte epostadressen din.",
            validity: "Denne lenken er kun gyldig i en kort periode av sikkerhetsgrunner.",
            expires: "Lenken utløper:",
            button_text: "Bekreft epost",
        }
    }

    fn build_nl() -> Self {
        Self {
            subject: "E-Mail wijzigingsverzoek",
            header: "E-Mail wijzigingsverzoek voor",
            click_link: "Klik op de onderstaande link om uw e-mailadres te bevestigen.",
            validity: "Deze link is om veiligheidsredenen slechts korte tijd geldig.",
            expires: "Link vervalt:",
            button_text: "E-Mail bevestigen",
        }
    }

    fn build_pl() -> Self {
        Self {
            subject: "Prośba o zmianę adresu e-mail",
            header: "Prośba o zmianę adresu e-mail dla",
            click_link: "Kliknij poniższy link, aby potwierdzić swój adres e-mail.",
            validity: "Ze względów bezpieczeństwa ten link jest ważny tylko przez krótki czas.",
            expires: "Link wygasa:",
            button_text: "Potwierdź adres e-mail",
        }
    }

    fn build_pt() -> Self {
        Self {
            subject: "Pedido de alteração de e-mail",
            header: "Pedido de alteração de e-mail para",
            click_link: "Clique na ligação abaixo para confirmar o seu endereço de e-mail.",
            validity: "Por motivos de segurança, esta ligação só é válida durante um curto período de tempo.",
            expires: "A ligação expira em:",
            button_text: "Confirmar e-mail",
        }
    }

    fn build_uk() -> Self {
        Self {
            subject: "Запит на зміну E-mail",
            header: "Запит на зміну E-mail для",
            click_link: "Натисніть посилання нижче, щоб підтвердити вашу E-mail адресу.",
            validity: "З міркувань безпеки це посилання дійсне лише протягом короткого часу.",
            expires: "Посилання дійсне до:",
            button_text: "Підтвердити E-mail",
        }
    }

    fn build_ru() -> Self {
        Self {
            subject: "Запрос на смену E-Mail",
            header: "Запрос на смену E-Mail для",
            click_link: "Нажмите на ссылку ниже, чтобы подтвердить ваш адрес E-Mail.",
            validity: "Из соображений безопасности эта ссылка действительна только в течение короткого времени.",
            expires: "Ссылка действительна до:",
            button_text: "Подтвердить E-Mail",
        }
    }

    fn build_zh_hans() -> Self {
        Self {
            subject: "电子邮件更改请求",
            header: "电子邮件更改请求：",
            click_link: "点击下方链接以确认您的电子邮件地址。",
            validity: "出于安全考虑，此链接仅在短时间内有效。",
            expires: "链接过期时间：",
            button_text: "确认电子邮件地址",
        }
    }
}
