use rauthy_common::language::Language;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct I18nEmailChangeInfoOld<'a> {
    pub subject: &'a str,
    pub header: &'a str,
    pub change_info: &'a str,
    pub click_link: &'a str,
    pub validity: &'a str,
    pub expires: &'a str,
    pub button_text: &'a str,
}

impl I18nEmailChangeInfoOld<'_> {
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

impl I18nEmailChangeInfoOld<'_> {
    fn build_en() -> Self {
        Self {
            subject: "E-Mail Change Request",
            header: "E-Mail change request for",
            change_info: "A change of your E-Mail address has been requested. New address:",
            click_link: "If you did not request this change, please click the Link below",
            validity: "This link is only valid for a short period of time for security reasons.",
            expires: "Link expires:",
            button_text: "Block Address Change",
        }
    }

    fn build_es() -> Self {
        Self {
            subject: "Solicitud de cambio de correo electrónico",
            header: "Solicitud de cambio de correo electrónico para",
            change_info: "Se ha solicitado el cambio de su dirección de correo electrónico. Nueva dirección:",
            click_link: "Si no ha solicitado este cambio, haga clic en el enlace de abajo",
            validity: "Por motivos de seguridad, este enlace solo es válido durante un breve período de tiempo.",
            expires: "El enlace caduca el:",
            button_text: "Bloquear cambio de dirección",
        }
    }

    fn build_cs() -> Self {
        Self {
            subject: "Žádost o změnu e-mailu",
            header: "Žádost o změnu e-mailu –",
            change_info: "Byla vyžádána změna vaší e-mailové adresy. Nová adresa:",
            click_link: "Pokud jste o tuto změnu nežádali, klikněte na odkaz níže.",
            validity: "Z bezpečnostních důvodů platí odkaz jen krátkou dobu.",
            expires: "Odkaz platí do:",
            button_text: "Zablokovat změnu adresy",
        }
    }

    fn build_de() -> Self {
        Self {
            subject: "E-Mail Wechsel Bestätigung",
            header: "E-Mail Wechsel angefordert für",
            change_info: "Der Wechsel der E-Mail Adresse wurde angefordert. Neue Adresse:",
            click_link: "Wurde dieser Wechsel nicht angefordert, bitte den unten stehenden Link klicken",
            validity: "Dieser Link ist aus Sicherheitsgründen nur für kurze Zeit gültig.",
            expires: "Link gültig bis:",
            button_text: "Adresswechsel Blockieren",
        }
    }

    fn build_fr() -> Self {
        Self {
            subject: "Demande de modification de l'e-mail",
            header: "Demande de modification par e-mail pour",
            change_info: "Un changement de votre adresse e-mail a été demandé. Nouvelle adresse :",
            click_link: "Si vous n'avez pas demandé cette modification, veuillez cliquer sur le lien ci-dessous",
            validity: "Ce lien n'est valable que pendant une courte période pour des raisons de sécurité.",
            expires: "Le lien expire :",
            button_text: "Bloquer le changement d'adresse",
        }
    }

    fn build_uk() -> Self {
        Self {
            subject: "Запит на зміну адреси E-mail",
            header: "Запит на зміну E-mail для",
            change_info: "Було надіслано запит на зміну вашої адреси E-mail. Нова адреса:",
            click_link: "Якщо ви не надсилали цей запит, будь ласка, натисніть посилання нижче",
            validity: "З міркувань безпеки це посилання дійсне лише протягом короткого часу.",
            expires: "Посилання дійсне до:",
            button_text: "Заблокувати зміну адреси",
        }
    }

    fn build_ru() -> Self {
        Self {
            subject: "Запрос на смену E-Mail",
            header: "Запрос на смену E-Mail для",
            change_info: "Был запрошен перенос вашего адреса E-Mail. Новый адрес:",
            click_link: "Если вы не запрашивали эту смену, пожалуйста, нажмите на ссылку ниже",
            validity: "Из соображений безопасности эта ссылка действительна только в течение короткого времени.",
            expires: "Ссылка действительна до:",
            button_text: "Заблокировать смену адреса",
        }
    }

    fn build_zh_hans() -> Self {
        Self {
            subject: "电子邮件更改请求",
            header: "电子邮件更改请求：",
            change_info: "有人请求更改您的账户的电子邮件地址。新邮箱为：",
            click_link: "如果您没有请求此更改，请点击下方的链接阻止此更改。",
            validity: "出于安全考虑，此链接仅在短时间内有效。",
            expires: "链接过期时间：",
            button_text: "阻止地址更改",
        }
    }

    fn build_it() -> Self {
        Self {
            subject: "Richiesta di cambio indirizzo email",
            header: "Richiesta di cambio indirizzo email per",
            change_info: "È stato richiesto un cambio del tuo indirizzo email. Nuovo indirizzo:",
            click_link: "Se non hai richiesto questa modifica, apri il link qui sotto.",
            validity: "Per motivi di sicurezza, il link è valido solo per un breve periodo.",
            expires: "Il link scade il:",
            button_text: "Blocca il cambio di indirizzo",
        }
    }

    fn build_ja() -> Self {
        Self {
            subject: "メールアドレス変更のご依頼",
            header: "メールアドレス変更のご依頼 -",
            change_info: "メールアドレスの変更が依頼されました。新しいアドレス:",
            click_link: "この変更に心当たりがない場合は、下のリンクをクリックしてください",
            validity: "このリンクは、安全のため短い時間だけ有効です。",
            expires: "リンクの有効期限:",
            button_text: "アドレスの変更を止める",
        }
    }

    fn build_ko() -> Self {
        Self {
            subject: "이메일 변경 요청",
            header: "이메일 변경 요청:",
            change_info: "이메일 주소 변경 요청이 있습니다. 새로운 주소:",
            click_link: "만약 이 변경을 요청한 적 없으면, 아래의 링크를 클릭해 주세요.",
            validity: "이 링크는 보안상의 이유로 짧은 시간 동안에만 유효합니다.",
            expires: "링크 만료일:",
            button_text: "주소 변경 차단",
        }
    }

    fn build_nb() -> Self {
        Self {
            subject: "Forespørsel om endring av e-postadresse",
            header: "Forespørsel om endring av e-postadresse for",
            change_info: "Det er bedt om en endring av e-postadressen din. Ny adresse:",
            click_link: "Hvis du ikke har bedt om denne endringen, vennligst klikk på lenken nedenfor",
            validity: "Denne lenken er bare gyldig i en kort periode av sikkerhetsmessige årsaker.",
            expires: "Lenken utløper:",
            button_text: "Blokker adresseendring",
        }
    }

    fn build_nl() -> Self {
        Self {
            subject: "E-Mail wijzigingsverzoek",
            header: "E-Mail wijzigingsverzoek voor",
            change_info: "Er is een wijziging van uw e-mailadres aangevraagd. Nieuw adres:",
            click_link: "Als u deze wijziging niet heeft aangevraagd, klik dan op de onderstaande link",
            validity: "Deze link is om veiligheidsredenen slechts korte tijd geldig.",
            expires: "Link vervalt:",
            button_text: "Adreswijziging blokkeren",
        }
    }

    fn build_pl() -> Self {
        Self {
            subject: "Prośba o zmianę adresu e-mail",
            header: "Prośba o zmianę adresu e-mail dla",
            change_info: "Poproszono o zmianę Twojego adresu e-mail. Nowy adres:",
            click_link: "Jeśli to nie Ty prosiłeś o tę zmianę, kliknij poniższy link",
            validity: "Ze względów bezpieczeństwa ten link jest ważny tylko przez krótki czas.",
            expires: "Link wygasa:",
            button_text: "Zablokuj zmianę adresu",
        }
    }

    fn build_pt() -> Self {
        Self {
            subject: "Pedido de alteração de e-mail",
            header: "Pedido de alteração de e-mail para",
            change_info: "Foi pedida a alteração do seu endereço de e-mail. Novo endereço:",
            click_link: "Se não pediu esta alteração, clique na ligação abaixo",
            validity: "Por motivos de segurança, esta ligação só é válida durante um curto período de tempo.",
            expires: "A ligação expira em:",
            button_text: "Bloquear alteração de endereço",
        }
    }
}
