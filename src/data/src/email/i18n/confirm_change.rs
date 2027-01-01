use rauthy_common::language::Language;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct I18nEmailConfirmChange<'a> {
    pub subject: &'a str,
    pub msg: &'a str,
    pub msg_from_admin: &'a str,
    /// followed by the name of the provider
    pub msg_from_provider: &'a str,
}

impl I18nEmailConfirmChange<'_> {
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

impl I18nEmailConfirmChange<'_> {
    fn build_cs() -> Self {
        Self {
            subject: "Změna e-mailu potvrzena",
            msg: "Vaše e-mailová adresa byla úspěšně změněna na:",
            msg_from_admin: "Změnu provedl správce.",
            msg_from_provider: "Adresa byla převzata při přihlášení přes tohoto poskytovatele:",
        }
    }

    fn build_de() -> Self {
        Self {
            subject: "E-Mail Wechsel bestätigt für",
            msg: "Die E-Mail Adresse wurde erfolgreich geändert zu:",
            msg_from_admin: "Diese Änderung wurde durch einen Administrator durchgeführt.",
            msg_from_provider: "Die Adresse wurde beim Login über diesen Provider übernommen:",
        }
    }

    fn build_en() -> Self {
        Self {
            subject: "E-Mail Change confirmed for",
            msg: "Your E-Mail address has been changed successfully to:",
            msg_from_admin: "This action was done by an Administrator.",
            msg_from_provider: "The address was taken over during a login with this provider:",
        }
    }

    fn build_es() -> Self {
        Self {
            subject: "Cambio de correo electrónico confirmado para",
            msg: "Su dirección de correo electrónico se ha cambiado correctamente a:",
            msg_from_admin: "Esta acción la ha realizado un administrador.",
            msg_from_provider: "La dirección se ha tomado al iniciar sesión con este proveedor:",
        }
    }

    fn build_fr() -> Self {
        Self {
            subject: "Changement d'adresse e-mail confirmé pour",
            msg: "Votre adresse e-mail a été modifiée avec succès et est désormais :",
            msg_from_admin: "Cette action a été effectuée par un administrateur.",
            msg_from_provider: "L'adresse a été reprise lors d'une connexion avec ce fournisseur :",
        }
    }

    fn build_nb() -> Self {
        Self {
            subject: "Epostbytte bekreftet for",
            msg: "Din epostadresse har blitt endret til:",
            msg_from_admin: "Denne endringen ble gjort av en administrator.",
            msg_from_provider: "Adressen ble hentet ved innlogging med denne leverandøren:",
        }
    }

    fn build_nl() -> Self {
        Self {
            subject: "E-Mail wijziging bevestigd voor",
            msg: "Uw e-mailadres is succesvol gewijzigd naar:",
            msg_from_admin: "Deze actie is uitgevoerd door een beheerder.",
            msg_from_provider: "Het adres is overgenomen bij het inloggen via deze provider:",
        }
    }

    fn build_pl() -> Self {
        Self {
            subject: "Zmiana adresu e-mail została potwierdzona dla",
            msg: "Twój adres e-mail został pomyślnie zmieniony na:",
            msg_from_admin: "Ta czynność została wykonana przez administratora.",
            msg_from_provider: "Adres został przejęty podczas logowania przez tego dostawcę:",
        }
    }

    fn build_pt() -> Self {
        Self {
            subject: "Alteração de e-mail confirmada para",
            msg: "O seu endereço de e-mail foi alterado com sucesso para:",
            msg_from_admin: "Esta ação foi realizada por um administrador.",
            msg_from_provider: "O endereço foi obtido durante um login com este fornecedor:",
        }
    }

    fn build_it() -> Self {
        Self {
            subject: "Cambio di indirizzo email confermato per",
            msg: "Il tuo indirizzo email è stato cambiato in:",
            msg_from_admin: "La modifica è stata effettuata da un amministratore.",
            msg_from_provider: "L'indirizzo è stato acquisito durante un accesso con questo provider:",
        }
    }

    fn build_ja() -> Self {
        Self {
            subject: "メールアドレスの変更完了のお知らせ",
            msg: "メールアドレスは次のとおり変更されました:",
            msg_from_admin: "この操作は管理者が行いました。",
            msg_from_provider: "このアドレスは、次のプロバイダーでのログイン時に引き継がれました:",
        }
    }

    fn build_ko() -> Self {
        Self {
            subject: "이메일 변경이 승인되었습니다:",
            msg: "이메일 주소가 다음 주소로 성공적으로 변경되었습니다:",
            msg_from_admin: "이 작업은 관리자가 수행했습니다.",
            msg_from_provider: "이 주소는 다음 공급자로 로그인할 때 가져왔습니다:",
        }
    }

    fn build_uk() -> Self {
        Self {
            subject: "Зміну E-mail підтверджено для",
            msg: "Вашу адресу E-mail було успішно змінено на:",
            msg_from_admin: "Цю дію було виконано адміністратором.",
            msg_from_provider: "Адресу було отримано під час входу через цього провайдера:",
        }
    }

    fn build_ru() -> Self {
        Self {
            subject: "Смена E-Mail подтверждена для",
            msg: "Ваш адрес E-Mail был успешно изменён на:",
            msg_from_admin: "Это действие было выполнено администратором.",
            msg_from_provider: "Адрес был получен при входе через этого провайдера:",
        }
    }

    fn build_zh_hans() -> Self {
        Self {
            subject: "电子邮件地址已更新：",
            msg: "您的电子邮件地址已成功更新为：",
            msg_from_admin: "此操作由管理员完成。",
            msg_from_provider: "该地址是在通过以下提供商登录时同步的：",
        }
    }
}
