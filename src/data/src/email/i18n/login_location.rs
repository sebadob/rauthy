use rauthy_common::language::Language;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct I18nEmailLoginLocation<'a> {
    pub subject: &'a str,
    pub unknown_location: &'a str,
    pub if_invalid: &'a str,
    pub revoke_link: &'a str,
    pub account_link: &'a str,
}

impl I18nEmailLoginLocation<'_> {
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

impl I18nEmailLoginLocation<'_> {
    fn build_cs() -> Self {
        Self {
            subject: "Bezpečnostní upozornění",
            unknown_location: "Přihlášení z neznámého místa",
            if_invalid: "Pokud jste se nepřihlašovali vy, ihned přístup zrušte a změňte své \
                přihlašovací údaje!",
            revoke_link: "Zrušit přístup",
            account_link: "Přehled účtu",
        }
    }

    fn build_de() -> Self {
        Self {
            subject: "Sicherheitswarnung",
            unknown_location: "Login von unbekannter Adresse",
            if_invalid: "Sollte es sich um einen ungültigen Login handeln, sollte dieser\
                sofort widerrufen und Login-Daten erneuert werden!",
            revoke_link: "Zugriff Entziehen",
            account_link: "Account Dashboard",
        }
    }

    fn build_en() -> Self {
        Self {
            subject: "Security Warning",
            unknown_location: "Login from unknown location",
            if_invalid: "If this is an invalid login, you should revoke it immediately and update \
                your credentials!",
            revoke_link: "Revoke Access",
            account_link: "Account Dashboard",
        }
    }

    fn build_es() -> Self {
        Self {
            subject: "Aviso de seguridad",
            unknown_location: "Inicio de sesión desde una ubicación desconocida",
            if_invalid: "Si no reconoce este inicio de sesión, ¡revóquelo de inmediato y actualice sus credenciales!",
            revoke_link: "Revocar acceso",
            account_link: "Panel de la cuenta",
        }
    }

    fn build_fr() -> Self {
        Self {
            subject: "Avertissement de sécurité",
            unknown_location: "Connexion depuis un emplacement inconnu",
            if_invalid: "Si cette connexion est invalide, vous devez la révoquer immédiatement et mettre à jour \
                vos identifiants !",
            revoke_link: "Révoquer l’accès",
            account_link: "Tableau de bord du compte",
        }
    }

    fn build_it() -> Self {
        Self {
            subject: "Avviso di sicurezza",
            unknown_location: "Accesso da una posizione sconosciuta",
            if_invalid: "Se non riconosci questo accesso, revocalo subito e cambia le tue credenziali.",
            revoke_link: "Revoca accesso",
            account_link: "Il tuo account",
        }
    }

    fn build_ja() -> Self {
        Self {
            subject: "セキュリティの警告",
            unknown_location: "見慣れない場所からのログイン",
            if_invalid: "心当たりのないログインであれば、すぐにアクセスを取り消し、パスワードなどの認証情報を変更してください。",
            revoke_link: "アクセスを取り消す",
            account_link: "アカウント画面",
        }
    }

    fn build_ko() -> Self {
        Self {
            subject: "Security Warning",
            unknown_location: "Login from unknown location",
            if_invalid: "If this is an invalid login, you should revoke it immediately and update \
                your credentials!",
            revoke_link: "Revoke Access",
            account_link: "Account Dashboard",
        }
    }

    fn build_nb() -> Self {
        Self {
            subject: "Sikkerhetsvarsel",
            unknown_location: "Innlogging fra ukjent adresse",
            if_invalid: "Hvis dette er en ugyldig innlogging, bør du tilbakekalle den umiddelbart og \
                oppdatere dine påloggingsopplysninger!",
            revoke_link: "Tilbakekall tilgang",
            account_link: "Kontodashboard",
        }
    }

    fn build_nl() -> Self {
        Self {
            subject: "Beveiligingswaarschuwing",
            unknown_location: "Inloggen vanaf onbekende locatie",
            if_invalid: "Als dit een ongeldige login is, moet u deze onmiddellijk intrekken en \
                uw inloggegevens bijwerken!",
            revoke_link: "Toegang intrekken",
            account_link: "Account Dashboard",
        }
    }

    fn build_pl() -> Self {
        Self {
            subject: "Ostrzeżenie bezpieczeństwa",
            unknown_location: "Logowanie z nieznanej lokalizacji",
            if_invalid: "Jeśli to logowanie nie było Twoje, natychmiast cofnij dostęp i zmień \
                swoje dane logowania!",
            revoke_link: "Cofnij dostęp",
            account_link: "Panel konta",
        }
    }

    fn build_pt() -> Self {
        Self {
            subject: "Aviso de segurança",
            unknown_location: "Início de sessão a partir de uma localização desconhecida",
            if_invalid: "Se não reconhece este início de sessão, revogue-o imediatamente e atualize as suas credenciais!",
            revoke_link: "Revogar acesso",
            account_link: "Painel da conta",
        }
    }

    fn build_uk() -> Self {
        Self {
            subject: "Попередження безпеки",
            unknown_location: "Вхід з невідомого місця",
            if_invalid: "Якщо це були не ви, вам слід негайно відкликати доступ та оновити \
                свої облікові дані!",
            revoke_link: "Відкликати доступ",
            account_link: "Панель акаунта",
        }
    }

    fn build_ru() -> Self {
        Self {
            subject: "Предупреждение безопасности",
            unknown_location: "Вход с неизвестного местоположения",
            if_invalid: "Если это был несанкционированный вход, вам следует немедленно отозвать \
                доступ и обновить свои учётные данные!",
            revoke_link: "Отозвать доступ",
            account_link: "Панель аккаунта",
        }
    }

    fn build_zh_hans() -> Self {
        Self {
            subject: "Security Warning",
            unknown_location: "Login from unknown location",
            if_invalid: "If this is an invalid login, you should revoke it immediately and update \
                your credentials!",
            revoke_link: "Revoke Access",
            account_link: "Account Dashboard",
        }
    }
}
