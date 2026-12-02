// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_templates.py`.

use core_domain::template::{EffectiveTemplatedField, Template, get_effective_field};
use core_domain::template_type::TemplateType;

use crate::ports::{ReadError, TemplatePort};

/// A template with the effective fields `get_effective_field` gives its stored
/// fields; fields no product of the template has are left out.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveTemplate {
    pub template: Template,
    pub fields: Vec<EffectiveTemplatedField>,
}

/// `GetTemplates`: the templates of a type.
#[derive(Debug, Clone, Copy)]
pub struct GetTemplates<'a> {
    templates: &'a dyn TemplatePort,
}

impl<'a> GetTemplates<'a> {
    pub fn new(templates: &'a dyn TemplatePort) -> Self {
        GetTemplates { templates }
    }

    /// The templates of the type in the port's order.
    pub fn execute(
        &self,
        template_type: TemplateType,
    ) -> Result<Vec<EffectiveTemplate>, ReadError> {
        let templates = self.templates.get_by_type(template_type)?;
        let mut effective = Vec::with_capacity(templates.len());
        for template in templates {
            let mut fields = Vec::new();
            for field in &template.fields {
                fields.extend(get_effective_field(
                    &field.field,
                    field.name.as_deref(),
                    field.default_value.as_ref(),
                    &template,
                ));
            }
            effective.push(EffectiveTemplate { template, fields });
        }
        Ok(effective)
    }
}
