//! Amazon DynamoDB (CD:7017-7048): the endpoint (`form.host`, placeholder
//! `dynamodb.us-east-1.amazonaws.com`) + Port, the SSL box (`forms/mod.rs`), the region
//! (`form.database`, placeholder `us-east-1`), the access key ID (`form.username`), the secret
//! access key (`form.password`) and the session token (`form.connection_string`, masked; a
//! Keychain secret like every `connection_string`). A new connection starts at region
//! `us-east-1`, port 443 and SSL on (`applyProfile` CD:2364-2368); an emptied region submits
//! as `us-east-1` (CD:3834-3841).

use gpui_kit::{prelude::*, AnyElement, Context};

use super::super::super::dialog::ConnectionDialog;
use super::super::super::widgets::{form_label, form_row, password_input, split_controls, text_input};
use super::super::Field;
use crate::i18n::t;

impl ConnectionDialog {
    /// The DynamoDB rows; `None` for a row the generic arms draw.
    pub(crate) fn render_dynamodb_row(
        &mut self,
        row: &'static str,
        wide: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let input = |field: Field, this: &Self| text_input(this.inputs.input(field)).w_full();
        let password = |field: Field, this: &Self| password_input(this.inputs.input(field)).w_full();
        let (small, control) = match row {
            "connection.dynamodbEndpoint" => {
                (false, split_controls(input(Field::DynamoEndpoint, self), input(Field::Port, self)).into_any_element())
            }
            "connection.dynamodbRegion" => (false, input(Field::DynamoRegion, self).into_any_element()),
            "connection.dynamodbAccessKeyId" => (false, input(Field::User, self).into_any_element()),
            "connection.dynamodbSecretAccessKey" => (false, password(Field::Password, self).into_any_element()),
            "connection.dynamodbSessionToken" => (true, password(Field::DynamoSessionToken, self).into_any_element()),
            _ => return None,
        };
        Some(form_row(row, wide, false, form_label(t(cx, row), small), control).into_any_element())
    }
}
