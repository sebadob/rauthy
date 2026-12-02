use rauthy_common::language::Language;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct I18nEmailConfirmChangeHtml<'a> {
    pub title: &'a str,
    pub text_changed: &'a str,
    pub text_login: &'a str,
    pub to: &'a str,
}

impl I18nEmailConfirmChangeHtml<'_> {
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

impl I18nEmailConfirmChangeHtml<'_> {
    fn build_cs() -> Self {
        Self {
            title: "Změna e-mailu potvrzena",
            text_changed: "Vaše e-mailová adresa byla změněna z",
            text_login: "Nyní se můžete přihlásit novou adresou.",
            to: "na",
        }
    }

    fn build_de() -> Self {
        Self {
            title: "E-Mail Wechsel bestätigt",
            text_changed: "Die E-Mail Adresse wurde erfolgreich geändert von",
            text_login: "Ein Login mit der neuen Adresse ist jetzt möglich.",
            to: "zu",
        }
    }

    fn build_en() -> Self {
        Self {
            title: "E-Mail Change confirmed",
            text_changed: "Your E-Mail address has been changed from",
            text_login: "You can now log in using your new address.",
            to: "to",
        }
    }

    fn build_es() -> Self {
        Self {
            title: "Cambio de correo electrónico confirmado",
            text_changed: "Su dirección de correo electrónico se ha cambiado de",
            text_login: "Ya puede iniciar sesión con su nueva dirección.",
            to: "a",
        }
    }

    fn build_fr() -> Self {
        Self {
            title: "Changement d'e-mail confirmé",
            text_changed: "Votre adresse e-mail a été modifiée",
            text_login: "Vous pouvez maintenant vous connecter en utilisant votre nouvelle adresse.",
            to: "à",
        }
    }

    fn build_it() -> Self {
        Self {
            title: "Cambio di indirizzo email confermato",
            text_changed: "Il tuo indirizzo email è stato cambiato da",
            text_login: "Ora puoi accedere con il tuo nuovo indirizzo.",
            to: "a",
        }
    }

    fn build_ja() -> Self {
        Self {
            title: "メールアドレスの変更完了",
            text_changed: "メールアドレスを変更しました。変更前",
            text_login: "今後は新しいアドレスでログインできます。",
            to: "変更後:",
        }
    }

    fn build_ko() -> Self {
        Self {
            title: "이메일 변경이 승인되었습니다.",
            text_changed: "이메일 주소가 다음으로부터 변경되었습니다",
            text_login: "이제 새로운 주소로 로그인할 수 있습니다.",
            to: "에서",
        }
    }

    fn build_nb() -> Self {
        Self {
            title: "E-postbytte bekreftet",
            text_changed: "Din epostadresse har blitt endret fra",
            text_login: "Du kan nå logge inn med din nye adresse.",
            to: "til",
        }
    }

    fn build_nl() -> Self {
        Self {
            title: "E-Mail wijziging bevestigd",
            text_changed: "Uw e-mailadres is gewijzigd van",
            text_login: "U kunt nu inloggen met uw nieuwe adres.",
            to: "naar",
        }
    }

    fn build_pl() -> Self {
        Self {
            title: "Zmiana adresu e-mail potwierdzona",
            text_changed: "Twój adres e-mail został zmieniony z",
            text_login: "Możesz teraz logować się nowym adresem.",
            to: "na",
        }
    }

    fn build_pt() -> Self {
        Self {
            title: "Alteração de e-mail confirmada",
            text_changed: "O seu endereço de e-mail foi alterado de",
            text_login: "Já pode iniciar sessão com o seu novo endereço.",
            to: "para",
        }
    }

    fn build_uk() -> Self {
        Self {
            title: "Зміну E-mail підтверджено",
            text_changed: "Вашу адресу E-mail було змінено з",
            text_login: "Тепер ви можете увійти, використовуючи вашу нову адресу.",
            to: "на",
        }
    }

    fn build_ru() -> Self {
        Self {
            title: "Смена E-Mail подтверждена",
            text_changed: "Ваш адрес E-Mail был изменён с",
            text_login: "Теперь вы можете войти, используя новый адрес.",
            to: "на",
        }
    }

    fn build_zh_hans() -> Self {
        Self {
            title: "电子邮件地址已更新",
            text_changed: "您的电子邮件地址已从",
            text_login: "您现在可以使用您的新地址进行登陆。",
            to: "更新为",
        }
    }
}
