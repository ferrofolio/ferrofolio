// SPDX-License-Identifier: AGPL-3.0-only

//! Ports of `ferrofolio/application/use_cases/create_template.py`,
//! `update_template.py` and `delete_template.py`.

use core_domain::Uuid;
use core_domain::template::{DefaultValueError, Template, validate_template_default_values};

use crate::ports::{IdGenerator, TemplateStore};
use crate::use_cases::Refusal;

/// `validate_template_default_values(template)`.
fn validate(template: &Template) -> Result<(), Refusal> {
    validate_template_default_values(template).map_err(|error| match error {
        DefaultValueError::Invalid(message) => Refusal::InvalidTemplateDefaultValue(message),
        DefaultValueError::NeedsPython(reason) => Refusal::PassOn(reason.to_owned()),
    })
}

/// `CreateTemplate`.
#[derive(Debug, Clone, Copy)]
pub struct CreateTemplate<'a> {
    pub templates: &'a dyn TemplateStore,
    pub ids: &'a dyn IdGenerator,
}

impl CreateTemplate<'_> {
    /// Stores the template under a new `uuid4()`, unless one of the same name and
    /// type exists or a default does not suit its field.
    pub fn execute(&self, mut template: Template) -> Result<(), Refusal> {
        if self
            .templates
            .get_by_name_and_type(&template.name, template.r#type)?
            .is_some()
        {
            // `str(TemplateAlreadyExists(name, type.value))`.
            return Err(Refusal::TemplateAlreadyExists(format!(
                "Template '{}' already exists for type {}",
                template.name,
                template.r#type.as_str()
            )));
        }
        validate(&template)?;
        template.id = self.ids.uuid4()?.to_string();
        self.templates.save(&template)?;
        Ok(())
    }
}

/// `UpdateTemplate`.
#[derive(Debug, Clone, Copy)]
pub struct UpdateTemplate<'a> {
    pub templates: &'a dyn TemplateStore,
}

impl UpdateTemplate<'_> {
    /// Replaces the template with the template's id, which must exist.
    pub fn execute(&self, template: &Template, id: Uuid) -> Result<(), Refusal> {
        if self.templates.get_by_id(id)?.is_none() {
            return Err(Refusal::TemplateNotFound);
        }
        validate(template)?;
        self.templates.update(template)?;
        Ok(())
    }
}

/// `DeleteTemplate`: deletes the template, if there is one.
#[derive(Debug, Clone, Copy)]
pub struct DeleteTemplate<'a> {
    pub templates: &'a dyn TemplateStore,
}

impl DeleteTemplate<'_> {
    pub fn execute(&self, id: Uuid) -> Result<(), Refusal> {
        self.templates.delete(id)?;
        Ok(())
    }
}
