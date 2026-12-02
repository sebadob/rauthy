use rauthy_common::language::Language;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct I18nEmailResetInfo<'a> {
    pub subject: &'a str,
    pub expires_1: &'a str,
    pub expires_2: &'a str,
    pub update: &'a str,
    pub button_text: &'a str,
}

impl I18nEmailResetInfo<'_> {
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

impl I18nEmailResetInfo<'_> {
    fn build_cs() -> Self {
        Self {
            subject: "Platnost hesla brzy vyprší",
            expires_1: "Vaše heslo ke službě",
            expires_2: "brzy vyprší:",
            update: "Heslo můžete změnit zde:",
            button_text: "Změnit heslo",
        }
    }

    fn build_de() -> Self {
        Self {
            subject: "Passwort läuft demnächst ab",
            expires_1: "Das Passwort für",
            expires_2: " läuft demnächst ab:",
            update: "Hier kann es erneuert werden:",
            button_text: "Passwort Erneuern",
        }
    }

    fn build_en() -> Self {
        Self {
            subject: "Password is about to expire",
            expires_1: "Your password for",
            expires_2: "is about to expire:",
            update: "You can update it here:",
            button_text: "Update Password",
        }
    }

    fn build_es() -> Self {
        Self {
            subject: "Su contraseña está a punto de caducar",
            expires_1: "Su contraseña para",
            expires_2: "está a punto de caducar:",
            update: "Puede actualizarla aquí:",
            button_text: "Actualizar contraseña",
        }
    }

    fn build_fr() -> Self {
        Self {
            subject: "Le mot de passe est sur le point d'expirer",
            expires_1: "Votre mot de passe pour",
            expires_2: "est sur le point d'expirer :",
            update: "Vous pouvez le mettre à jour ici :",
            button_text: "Mettre à jour le mot de passe",
        }
    }

    fn build_it() -> Self {
        Self {
            subject: "La password sta per scadere",
            expires_1: "La tua password per",
            expires_2: "scadrà a breve:",
            update: "Puoi cambiarla qui:",
            button_text: "Cambia password",
        }
    }

    fn build_ja() -> Self {
        Self {
            subject: "パスワードの有効期限が近づいています",
            expires_1: "お使いの",
            expires_2: "のパスワードの有効期限が近づいています:",
            update: "こちらから変更できます:",
            button_text: "パスワードを変更する",
        }
    }

    fn build_ko() -> Self {
        Self {
            subject: "비밀번호가 곧 만료됩니다.",
            expires_1: "",
            expires_2: "의 비밀번호가 곧 만료됩니다:",
            update: "다음에서 변경할 수 있습니다:",
            button_text: "비밀번호 변경",
        }
    }
    fn build_nb() -> Self {
        Self {
            subject: "Passordet ditt utløper snart",
            expires_1: "Passordet ditt for",
            expires_2: "utløper snart:",
            update: "Du kan oppdatere det her:",
            button_text: "Oppdater passord",
        }
    }

    fn build_nl() -> Self {
        Self {
            subject: "Wachtwoord verloopt binnenkort",
            expires_1: "Uw wachtwoord voor",
            expires_2: "verloopt binnenkort:",
            update: "U kunt het hier bijwerken:",
            button_text: "Wachtwoord bijwerken",
        }
    }

    fn build_pl() -> Self {
        Self {
            subject: "Hasło wkrótce wygaśnie",
            expires_1: "Twoje hasło dla",
            expires_2: "wkrótce wygaśnie:",
            update: "Możesz je zmienić tutaj:",
            button_text: "Zmień hasło",
        }
    }

    fn build_pt() -> Self {
        Self {
            subject: "A palavra-passe está prestes a expirar",
            expires_1: "A sua palavra-passe para",
            expires_2: "está prestes a expirar:",
            update: "Pode atualizá-la aqui:",
            button_text: "Atualizar palavra-passe",
        }
    }

    fn build_uk() -> Self {
        Self {
            subject: "Термін дії пароля скоро закінчиться",
            expires_1: "Термін дії вашого пароля для",
            expires_2: " скоро закінчиться:",
            update: "Ви можете оновити його тут:",
            button_text: "Оновити пароль",
        }
    }

    fn build_ru() -> Self {
        Self {
            subject: "Срок действия пароля скоро истечёт",
            expires_1: "Ваш пароль для",
            expires_2: " скоро истечёт:",
            update: "Вы можете обновить его здесь:",
            button_text: "Обновить пароль",
        }
    }

    fn build_zh_hans() -> Self {
        Self {
            subject: "您的密码即将过期",
            expires_1: "",
            expires_2: "的密码即将过期：",
            update: "您可以在此处更新密码：",
            button_text: "更新密码",
        }
    }
}
